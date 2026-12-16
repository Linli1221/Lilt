use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

/// Configuration for generating and compiling the Windows NSIS installer.
#[derive(Debug, Clone)]
pub struct NsisConfig {
    pub app_name: String,
    pub identifier: String,
    pub version: String,
    pub exe_name: String,
    pub publisher: String,
    pub out_installer: PathBuf,
    pub payload_files: Vec<PathBuf>,
    pub icon_path: Option<PathBuf>,
}

const CLOSE_APP_PS1: &str = r#"$ErrorActionPreference = 'SilentlyContinue'
$dir = $env:MYGO_APP_DIR.TrimEnd('\') + '\'
$installer = (Get-CimInstance Win32_Process -Filter "ProcessId=$PID").ParentProcessId
function Get-AppProcess {
    @(Get-CimInstance Win32_Process | Where-Object {
        $_.ExecutablePath -and $_.ProcessId -ne $PID -and $_.ProcessId -ne $installer -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase)
    } | ForEach-Object { Get-Process -Id $_.ProcessId })
}
$running = Get-AppProcess
if ($running.Count -eq 0) { exit 0 }
if ($env:MYGO_APP_CHECK -eq '1') { exit 2 }
foreach ($p in $running) { [void]$p.CloseMainWindow() }
$deadline = (Get-Date).AddSeconds(10)
foreach ($p in $running) {
    $left = [int]($deadline - (Get-Date)).TotalMilliseconds
    if ($left -lt 0) { $left = 0 }
    [void]$p.WaitForExit($left)
}
$running = @(Get-AppProcess)
if ($running.Count -eq 0) { exit 0 }
$running | Stop-Process -Force
$deadline = (Get-Date).AddSeconds(10)
foreach ($p in $running) {
    $left = [int]($deadline - (Get-Date)).TotalMilliseconds
    if ($left -lt 0) { $left = 0 }
    [void]$p.WaitForExit($left)
}
if (@(Get-AppProcess).Count -gt 0) { exit 1 }
exit 0
"#;

/// Escapes strings for double-quoted NSIS literals.
pub fn nsis_escape(s: &str) -> String {
    s.replace('$', "$$")
        .replace('"', "$\\\"")
        .replace('\n', "$\\n")
        .replace('\r', "$\\r")
        .replace('\t', "$\\t")
}

fn nsis_string(s: &str) -> String {
    format!("\"{}\"", nsis_escape(s))
}

/// Renders an NSIS installer script compatible with Lilt's MyGo installer layout:
/// per-user `$LOCALAPPDATA\Programs\Lilt`, `HKCU\...\Uninstall\dev.amamiya.qqmusic`,
/// silent `/S` upgrade support, and clean uninstallation.
pub fn render_nsis_script(cfg: &NsisConfig) -> String {
    let uninstall_key = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}",
        cfg.identifier
    );
    let shortcut = format!("{}.lnk", nsis_escape(&cfg.app_name));
    let exe_escaped = nsis_escape(&cfg.exe_name);
    let out_str = nsis_string(&cfg.out_installer.to_string_lossy());
    let dir_name = nsis_escape(&cfg.app_name);

    let icon_defines = match &cfg.icon_path {
        Some(ico) => {
            let s = nsis_string(&ico.to_string_lossy());
            format!("!define MUI_ICON {s}\n!define MUI_UNICON {s}\n")
        }
        None => String::new(),
    };

    let mut file_cmds = String::new();
    for p in &cfg.payload_files {
        let s = nsis_string(&p.to_string_lossy());
        if p.is_dir() {
            file_cmds.push_str(&format!("  File /r {s}\n"));
        } else {
            file_cmds.push_str(&format!("  File {s}\n"));
        }
    }

    let mut ps_write = String::new();
    for line in CLOSE_APP_PS1.lines() {
        let with_crlf = format!("{line}\r\n");
        ps_write.push_str(&format!("  FileWrite $2 {}\n", nsis_string(&with_crlf)));
    }

    let close_fn = |prefix: &str| -> String {
        let cmd = r#"'"$1" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "& ([scriptblock]::Create([IO.File]::ReadAllText($$env:MYGO_APP_SCRIPT)))"'"#;
        let running_msg = nsis_string(&format!("{} is running. Close it to continue?", cfg.app_name));
        let stuck_msg = nsis_string(&format!(
            "{} is still running. Quit it, then try again.",
            cfg.app_name
        ));
        format!(
            r#"; Quits the app running from the folder on the stack.
Function {prefix}CloseApp
  Exch $0
  Push $1
  Push $2
  StrCpy $1 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists $1 +2
  StrCpy $1 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists $1 0 done
  InitPluginsDir
  FileOpen $2 "$PLUGINSDIR\close-app.ps1" w
{ps_write}  FileClose $2
  System::Call 'Kernel32::SetEnvironmentVariable(t "MYGO_APP_SCRIPT", t "$PLUGINSDIR\close-app.ps1")'
  System::Call 'Kernel32::SetEnvironmentVariable(t "MYGO_APP_DIR", t r0)'
  IfSilent close
  System::Call 'Kernel32::SetEnvironmentVariable(t "MYGO_APP_CHECK", t "1")'
  nsExec::Exec {cmd}
  Pop $2
  System::Call 'Kernel32::SetEnvironmentVariable(t "MYGO_APP_CHECK", t "")'
  StrCmp $2 "2" 0 done
  MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION {running_msg} IDOK close
  Abort
  close:
  nsExec::Exec {cmd}
  Pop $2
  StrCmp $2 "1" 0 done
  MessageBox MB_OK|MB_ICONSTOP {stuck_msg} /SD IDOK
  SetErrorLevel 2
  Quit
  done:
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

"#
        )
    };

    let uninstall_key_str = nsis_string(&uninstall_key);
    let display_name = nsis_string(&cfg.app_name);
    let display_ver = nsis_string(&cfg.version);
    let publisher_line = if cfg.publisher.trim().is_empty() {
        String::new()
    } else {
        format!(
            "  WriteRegStr HKCU {uninstall_key_str} \"Publisher\" {}\n",
            nsis_string(&cfg.publisher)
        )
    };

    format!(
        r#"Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
Name {display_name}
OutFile {out_str}
InstallDir "$LOCALAPPDATA\Programs\{dir_name}"
InstallDirRegKey HKCU {uninstall_key_str} "InstallLocation"
RequestExecutionLevel user
BrandingText " "
{icon_defines}!define MUI_FINISHPAGE_RUN "$INSTDIR\{exe_escaped}"
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(LILT_DESKTOP_SHORTCUT)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!include "MUI2.nsh"
!include "FileFunc.nsh"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"
LangString LILT_DESKTOP_SHORTCUT ${{LANG_SIMPCHINESE}} "创建桌面快捷方式"
LangString LILT_DESKTOP_SHORTCUT ${{LANG_ENGLISH}} "Create Desktop Shortcut"

Function OwnFolder
  Push $0
  ReadRegStr $0 HKCU {uninstall_key_str} "InstallLocation"
  StrCmp $0 $INSTDIR done
  ${{GetFileName}} $INSTDIR $0
  StrCmp $0 "{dir_name}" done
  ${{DirState}} $INSTDIR $0
  StrCmp $0 1 0 done
  StrCpy $INSTDIR "$INSTDIR\{dir_name}"
  done:
  Pop $0
FunctionEnd

{}{}{}Section
  Call OwnFolder
  Push "$INSTDIR"
  Call CloseApp
  SetOutPath "$INSTDIR"
{file_cmds}  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortCut "$SMPROGRAMS\{shortcut}" "$INSTDIR\{exe_escaped}"
  WriteRegStr HKCU {uninstall_key_str} "DisplayName" {display_name}
  WriteRegStr HKCU {uninstall_key_str} "DisplayVersion" {display_ver}
  WriteRegStr HKCU {uninstall_key_str} "DisplayIcon" "$INSTDIR\{exe_escaped}"
{publisher_line}  WriteRegStr HKCU {uninstall_key_str} "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU {uninstall_key_str} "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU {uninstall_key_str} "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU {uninstall_key_str} "NoModify" 1
  WriteRegDWORD HKCU {uninstall_key_str} "NoRepair" 1
SectionEnd

Function CreateDesktopShortcut
  SetOutPath "$INSTDIR"
  CreateShortCut "$DESKTOP\{shortcut}" "$INSTDIR\{exe_escaped}"
FunctionEnd

Function un.DeleteShortcut
  Exch $0
  Push $1
  StrCpy $1 50
  retry:
    ClearErrors
    Delete $0
    IfErrors 0 done
    IntOp $1 $1 - 1
    IntCmp $1 0 done
    Sleep 100
    Goto retry
  done:
  Pop $1
  Pop $0
FunctionEnd

Section "Uninstall"
  Push "$INSTDIR"
  Call un.CloseApp
  Push "$SMPROGRAMS\{shortcut}"
  Call un.DeleteShortcut
  Push "$DESKTOP\{shortcut}"
  Call un.DeleteShortcut
  DeleteRegKey HKCU {uninstall_key_str}
  RMDir /r "$INSTDIR"
SectionEnd
"#,
        close_fn(""),
        close_fn("un."),
        ""
    )
}

/// Writes an NSIS script with UTF-8 BOM (`Unicode true` requires BOM for non-ASCII strings).
pub fn write_nsis_script_utf8_bom(path: &Path, script: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut bytes = Vec::with_capacity(3 + script.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Locates `makensis` / `makensis.exe` on `PATH` or standard Windows install directories.
pub fn find_makensis() -> Option<PathBuf> {
    if let Ok(output) = Command::new("makensis").arg("-VERSION").output() {
        if output.status.success() {
            return Some(PathBuf::from("makensis"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(base) = std::env::var(var) {
                let candidate = Path::new(&base).join("NSIS").join("makensis.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Executes `makensis -V2 <nsi_path>`.
pub fn compile_nsis(makensis: &Path, nsi_path: &Path) -> Result<()> {
    let output = Command::new(makensis)
        .arg("-V2")
        .arg(nsi_path)
        .output()
        .with_context(|| format!("running {}", makensis.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!("makensis failed ({}):\n{stdout}\n{stderr}", output.status);
    }
    Ok(())
}

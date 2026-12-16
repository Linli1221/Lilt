use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=shaders/common.hlsli");
    println!("cargo:rerun-if-changed=shaders/fullscreen.vs.hlsl");
    println!("cargo:rerun-if-changed=shaders/backdrop.ps.hlsl");
    println!("cargo:rerun-if-changed=shaders/flow.ps.hlsl");
    println!("cargo:rerun-if-changed=shaders/fog.ps.hlsl");

    #[cfg(target_os = "windows")]
    windows_compile::compile_all();
}

#[cfg(target_os = "windows")]
mod windows_compile {
    use super::*;
    use std::ffi::CString;
    use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows_core::PCSTR;

    pub fn compile_all() {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
        let shader_dir = Path::new("shaders");
        let common = fs::read_to_string(shader_dir.join("common.hlsli"))
            .expect("failed to read shaders/common.hlsli");

        compile_shader(
            &shader_dir.join("fullscreen.vs.hlsl"),
            None,
            "main",
            "vs_5_0",
            &out_dir.join("fullscreen.vs.cso"),
        );

        for name in ["backdrop", "flow", "fog"] {
            let src_path = shader_dir.join(format!("{name}.ps.hlsl"));
            compile_shader(
                &src_path,
                Some(&common),
                "main",
                "ps_5_0",
                &out_dir.join(format!("{name}.ps.cso")),
            );
        }
    }

    fn compile_shader(
        path: &Path,
        prefix: Option<&str>,
        entry: &str,
        target: &str,
        out_path: &Path,
    ) {
        let body = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let full_source = match prefix {
            Some(p) => format!("{p}\n#line 1 \"{}\"\n{body}", path.display()),
            None => body,
        };

        let source_name = CString::new(path.to_string_lossy().as_ref()).unwrap();
        let entry_c = CString::new(entry).unwrap();
        let target_c = CString::new(target).unwrap();

        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;

        // SAFETY: `full_source` stays alive for the duration of `D3DCompile`, and
        // output blobs are COM-managed by `Option<ID3DBlob>`.
        let hr = unsafe {
            D3DCompile(
                full_source.as_ptr().cast(),
                full_source.len(),
                PCSTR(source_name.as_ptr().cast()),
                None,
                None,
                PCSTR(entry_c.as_ptr().cast()),
                PCSTR(target_c.as_ptr().cast()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut errors),
            )
        };

        if let Err(err) = hr {
            let msg = errors
                .as_ref()
                .map(|blob| unsafe {
                    let ptr = blob.GetBufferPointer() as *const u8;
                    let len = blob.GetBufferSize();
                    String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
                })
                .unwrap_or_else(|| err.to_string());
            panic!("D3DCompile failed for {}: {msg}", path.display());
        }

        let blob = code.expect("D3DCompile succeeded without output blob");
        // SAFETY: `ID3DBlob` returns a valid pointer and byte length until dropped.
        let bytes = unsafe {
            let ptr = blob.GetBufferPointer() as *const u8;
            let len = blob.GetBufferSize();
            std::slice::from_raw_parts(ptr, len)
        };
        fs::write(out_path, bytes)
            .unwrap_or_else(|err| panic!("failed to write {}: {err}", out_path.display()));
    }
}

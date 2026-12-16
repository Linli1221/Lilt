<div align="center">
  <img src="apps/lilt-desktop/assets/icon.png" alt="Lilt" width="96" height="96" />
  <h1>Lilt</h1>
  <p><strong>基于 Rust + GPUI 构建的 Windows 原生 QQ 音乐客户端，追求安静、轻量、流畅的原生体验。</strong></p>
  <p>
    <img src="https://img.shields.io/badge/Windows-0067C0?logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxNiAxNiI%2BPHBhdGggZmlsbD0id2hpdGUiIGQ9Ik0wIDBoNy41djcuNUgwek04LjUgMEgxNnY3LjVIOC41ek0wIDguNWg3LjVWMTZIMHpNOC41IDguNUgxNlYxNkg4LjV6Ii8%2BPC9zdmc%2B" alt="Windows" />
  </p>
  <p>
    <a href="#功能">功能</a> ·
    <a href="#构建">构建</a> ·
    <a href="https://github.com/Amamiya23/Lilt/releases">下载</a> ·
    <a href="LICENSE">AGPL-3.0</a>
  </p>
</div>

## 功能

- QQ / 微信扫码登录
- 每日推荐、个性化歌曲、推荐歌单、歌单广场、排行榜、我的歌单
- 搜索单曲、歌手、专辑，支持搜索联想
- 在线播放受支持的音乐，支持音质切换
- 音量平衡模式，减小不同歌曲之间的音量差异
- 外部歌词：桌面歌词、Windows 任务栏歌词

> 未登录可浏览和播放 QQ 允许匿名收听的歌曲。左下角「登录 QQ 音乐」可选择使用手机 QQ 或微信扫码。会员与版权权限由 QQ 音乐服务决定。

## 构建

需要 Rust 工具链（Windows MSVC 或 `x86_64-pc-windows-gnu` + LLVM-MinGW）。`.cargo/config.toml` 已包含预编译的 GPUI D3D11 着色器配置（`.cargo/gpui-shaders/`）。

```powershell
cargo check --workspace --all-targets             # 全量静态检查
cargo test --workspace                            # 运行全部工作区测试
cargo build --release -p lilt-desktop             # 构建桌面端发布二进制
cargo run -p xtask -- changelog --version 0.7.0   # 发布打包与签名辅助命令（详见 xtask/README.md）
```

> 说明：Windows 安装包生成需要安装 NSIS（`makensis`）。原 Go/MyGo 历史版本保留在 `main` 分支。

## 致谢

- [GPUI](https://github.com/zed-industries/zed)：高性能 GPU 加速原生 UI 框架
- [MyGo](https://github.com/egoist/mygo) / [Lilt (Go)](https://github.com/Amamiya23/Lilt)：原版界面设计与交互参考
- [qq-music-api](https://github.com/Rain120/qq-music-api)：提供登录、个人内容获取、歌曲播放等

**本项目与 QQ 音乐官方无关，音乐版权归各权利人所有。**

## 许可证

[AGPL-3.0](LICENSE)

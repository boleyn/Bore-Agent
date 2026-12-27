# CLI 构建与验证

[使用手册](HANDBOOK.md) · [Rust 入口](../../crates/bore-host/src/main.rs) · [服务器授权](../../crates/bore-server/src/auth/cli.rs)

## 构建单文件

使用 Rust 1.94 和本机链接工具链。macOS 先完成[签名配置](#macos-升级签名)。在仓库根目录运行 `sh scripts/build-cli.sh`。脚本会构建 `bore-host` 并将同一个二进制文件按系统和处理器命名，放入 `.aistudio/device-downloads/`。目标机器无需安装 Go、Node、Python 或桌面应用即可运行 CLI 本身。

| 平台 | Rust target | 下载文件 |
| --- | --- | --- |
| macOS Apple 芯片 | aarch64-apple-darwin | bore-darwin-arm64 |
| macOS Intel | x86_64-apple-darwin | bore-darwin-amd64 |
| Linux ARM64 | aarch64-unknown-linux-gnu | bore-linux-arm64 |
| Linux x64 | x86_64-unknown-linux-gnu | bore-linux-amd64 |
| Windows x64 | x86_64-pc-windows-msvc 或 x86_64-pc-windows-gnu | bore-windows-amd64.exe |

可用 Git Bash 运行 Windows 构建，也可在 PowerShell 执行 `cargo build --release --locked -p bore-host` 后按表复制 `target/release/bore-host.exe`。跨平台编译时，先安装相应 Rust target、C 编译器和链接器，再将 target 作为脚本参数。正式分发前需按所在平台的要求签名和验证安装包。

两套 Compose 都将下载目录只读挂载到 `/app/public/downloads`。只放公开的发行文件，**禁止在此目录存储密钥或用户数据**。先准备文件，再启动或重启 Web 服务，Next.js 会在启动时索引静态资源。网页会先检查所选文件是否可用。部署路径、网关请求头和下载内容核对见[发布 CLI 和配置反向代理](../../docs/deployment.md#发布-cli-和配置反向代理)。

## macOS 升级签名

Mac 下载包需要在有签名身份的 Mac 上生成。用 `security find-identity -v -p codesigning` 查看可用证书。选择自己的构建证书，将其 40 位十六进制指纹保存在构建机上。团队分发请使用相应的 Developer ID Application 证书，并按分发渠道的要求进行公证。个人开发证书只适合本地测试，签名包会带上开发者的公开身份信息。

首次配置时，在构建机的交互式终端输入所选证书的指纹。已有配置会保留。指纹文件只记录证书标识，私钥留在构建机的钥匙串中。

```sh
(
  set -eu
  umask 077
  mkdir -p "$HOME/.bore"
  pin="$HOME/.bore/macos-signing-identity"
  if [ ! -e "$pin" ]; then
    printf '请输入 40 位证书指纹 > '
    IFS= read -r fingerprint
    printf '%s\n' "$fingerprint" | LC_ALL=C grep -Eq '^[0-9A-Fa-f]{40}$'
    printf '%s\n' "$fingerprint" > "$pin"
  fi
)
```

每次发布前，在仓库根目录运行以下命令。默认只生成当前架构的文件。两种 Mac 架构都需提供时，安装对应 Rust target 和链接工具链，分别运行 `sh scripts/build-cli.sh aarch64-apple-darwin` 和 `sh scripts/build-cli.sh x86_64-apple-darwin`。

```sh
sh scripts/check-cli-signing.sh && sh scripts/build-cli.sh
```

- 自动构建可设置 `BORE_MACOS_SIGN_IDENTITY` 覆盖指纹文件。不要将私钥或凭据写入仓库。
- [签名脚本](../../scripts/sign-macos-cli.sh)在临时文件上固定标识符 `com.bore.agent.cli` 并核对叶证书。**只有下载目录已保留对应架构的旧签名包时**，脚本才能同时核对新版本是否满足旧包的签名要求。换构建机或使用全新 CI 环境时，先从可信制品库恢复上次发布的同名签名包。
- 证书缺失、签名失败或签名要求不匹配时，脚本停止发布并保留旧文件。只在本机调试可直接 `cargo build --release --locked -p bore-host`，不要用调试产物替换已签名的下载包。

`check-cli-signing.sh` 构建两个内容不同的程序，使用独立、随机命名的测试项验证第二版能在禁用交互时读取第一版写入的钥匙串数据，结束时清理测试项。旧版临时签名依赖可执行文件哈希，首次迁移可能仍需授权。参见 Apple 的[代码签名与程序身份说明](https://developer.apple.com/library/archive/documentation/Security/Conceptual/CodeSigningGuide/AboutCS/AboutCS.html)。

## 两类授权

```mermaid
sequenceDiagram
    actor U as 用户
    participant T as Bore CLI
    participant W as 工作台
    participant H as 账号云电脑
    T->>W: POST /api/cli/start
    W-->>T: 短期用户码和私有设备码
    T-->>U: 仅显示用户码和同源网页地址
    U->>W: 网页登录、输入用户码、选定云项目
    W->>W: 校验归属和执行位置，单次批准
    T->>W: POST /api/cli/token 轮询
    W-->>T: 单次兑换云项目凭证
    T->>W: POST /api/cli/chat
    W->>H: 重新校验项目后启动官方 Hermes
    H-->>T: 经 Rust 网关返回文本流
```

登录交互参考 [RFC 8628 设备授权流程](https://www.rfc-editor.org/rfc/rfc8628.html)，使用 Bore 自己的 API。短期登录码必须手动输入。服务端保存凭证摘要，在批准、兑换和调用时检查有效期、归属与项目类型。网站账号和 CLI 使用不同凭证。CLI 不接受从服务器返回的跨站跳转。

[设备客户端](../../crates/bore-host/src/device.rs)单独兑换邀请，使用 Ed25519 挑战和短期票据向同源网关建立 WebSocket。网关需要支持升级 `/local-device/connect`，转发 Authorization、Host、X-Forwarded-Proto、X-Bore-Agent、X-Bore-Directory、X-Bore-Pty、X-Bore-Files、X-FastGPT-Clock。目录授权按设备、账户、项目、版本和租约校验。工作进程由同一可执行文件的 `stdio` 模式启动。断线和撤销会回收工作进程。

默认配置目录为用户主目录下的 `.bore`。macOS 默认使用钥匙串保管会话与设备凭证，Windows 使用用户级 DPAPI。Linux 使用属主私有目录和文件。指定绝对路径 `BORE_HOME` 可隔离多个配置，macOS 下自定义目录和 Linux 一样使用 0700 目录与 0600 文件。不要把配置放进所共享的工作区。

## 测试

```sh
cargo test --locked -p bore-host
cargo build --locked -p bore-host
export BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host"
cargo test --locked -p bore-server desktop_bridge -- --ignored
sh scripts/check-server.sh
```

设备测试使用 Unix 伪终端、真实 CLI 进程和临时网关。授权测试使用隔离的 MongoDB。最后一项需要 Docker 和本地 Web 镜像。

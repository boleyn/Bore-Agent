# 本机连接器本地联调

首次接手请阅读 [客户端与后端开发接手指南](HANDBOOK.md)。

## 桌面智能体

网页沿用账号配对和目录授权。Go 客户端通过已有的 WebSocket 主动连接平台。用户批准执行后，客户端在批准的目录启动一个 `bore-host stdio` 子进程。聊天、文件操作与命令共用这个 Rust 进程，桌面无需额外开放 HTTP 端口。仅授权浏览器不会获得执行权限。

```mermaid
sequenceDiagram
    participant W as 网页与平台
    participant D as 桌面连接器
    participant R as 本机 bore-host
    D->>W: WebSocket 配对，声明 stdio-v1
    W->>D: 申请目录授权和执行租约
    D->>D: 核对本机账号、目录和授权版本
    W->>D: open
    D->>R: 从授权目录启动
    loop 任务进行中
        W->>D: write，分片发送请求
        D->>R: 一行 JSON
        R-->>D: 一行 JSON
        D-->>W: 返回首片，其余按 pull 读取
    end
    W->>D: close
    D->>R: 结束进程和工具子进程
```

本机参数由已确认的授权决定。网页不能指定要启动的程序或改变启动目录。单行上限为 32 MiB，按每片最多 64 KiB 原始字节传输。每片均校验授权和顺序，丢失的操作不会自动重放。平台每 20 秒续租，租约失效、断线、用户撤销或托盘停止时，客户端会关闭本轮进程。授权目录是命令的默认工作目录，普通用户权限下执行的命令仍可访问该账号可访问的其他位置。

## 启动网页

按仓库 [README](../../README.md) 配置本地服务。已有运行中的平台可直接使用。源码开发时在仓库根目录运行以下命令。

```sh
bun run dev
```

`bore-server` 统一处理公开请求、配对及设备 WebSocket，Next.js 提供页面渲染。开发端口默认为 3000，Docker 本地部署通常使用 18367。客户端通过服务发现获取同源的 `/local-device/connect` 地址。仅运行 Next.js 无法接入设备。

## 调试客户端

本机构建需要 `go.mod` 指定的 Go 工具链和支持 Rust 2024 的 Cargo。macOS 原生窗口还需要 Xcode Command Line Tools。在仓库根目录编译调试版。

```sh
cargo build --locked -p bore-host
export BORE_HOST_BINARY="$PWD/target/debug/bore-host"
cd projects/local-device
go run ./cmd/connector --platform http://127.0.0.1:18367 --state-dir "$PWD/../../.aistudio/desktop-dev"
```

将地址换成实际运行的平台。独立状态目录可以避免与正式客户端共用身份。只接受绝对路径的 `BORE_HOST_BINARY`。缺少可执行程序时，设备仍可配对，启动智能体会收到 `agent_unavailable`。使用旧版连接器时请更新客户端，网关代理也需要保留升级请求中的 `X-Bore-Agent` 和 `X-FastGPT-Clock`。

## 本机 MCP 插件

在本机安装受信任的 stdio 服务后，按[宿主插件说明](../../docs/agent-architecture.md#在云电脑或连接器运行插件)准备配置。连接器默认关闭这项能力。要启用它，先从托盘退出，再在本机指定项目目录以外的绝对配置路径。macOS 本地调试示例可使用下面的命令。

```sh
BORE_HOST_MCP_CONFIG="$HOME/.config/bore/mcp.json" \
  "/Applications/伯仁连接器.app/Contents/MacOS/伯仁连接器"
```

每轮主对话重新读取本机配置。只有获取目录执行授权并在平台启用 MCP 后，Rust 宿主才会发布服务名。计划获批前和子智能体都不能启动服务。插件在当前用户主目录运行，项目路径通过 `BORE_PROJECT_ROOT` 传入。关闭客户端或取消本轮任务时，服务会随宿主回收。测试 `TestRustHostMCP` 需要本机已安装 Node.js 和已构建的 `BORE_HOST_TEST_BINARY`。

## 可选的本机模型

默认由平台中继模型请求，桌面进程不会收到平台的模型密钥。要直接访问电脑上的 OpenAI 兼容接口，可以在启动连接器的终端设置以下环境变量。

| 变量 | 用法 |
|---|---|
| `BORE_MODEL_BASE_URL` | 启用本机直连，填写基础地址，例如 `http://127.0.0.1:11434/v1`。Rust 自动追加 `/chat/completions` |
| `BORE_MODEL_NAME` | 本机模型名。留空时使用网页选择的模型 |
| `BORE_MODEL_KEY` | 接口需要鉴权时，由本机凭据管理工具注入。不要填入打包参数、网页或版本库 |

例如在 macOS 安装后，可先从托盘退出连接器，再从终端启动一次。以下示例适用于无需密钥的本地服务，将模型名替换为本机已安装的名称。

```sh
BORE_MODEL_BASE_URL=http://127.0.0.1:11434/v1 BORE_MODEL_NAME=local-model \
  "/Applications/伯仁连接器.app/Contents/MacOS/伯仁连接器"
```

连接器启动时读取本机配置，仅传给 Rust 智能体。原生辅助程序、浏览器及智能体启动的命令不会继承这三项设置。修改配置后请退出再重新启动。直连期间，网页仍会收到会话事件、工具输出和聊天结果。

## 构建安装包

构建器默认运行 `cargo build --locked --release -p bore-host`。macOS 将程序放入应用包的 `Contents/MacOS` 并单独签名。带内置浏览器的 Windows 安装包把 `bore-host.exe` 放到主程序旁。Windows 和 Linux 便携版将可执行文件嵌入单文件连接器，运行时在当前用户缓存中按内容摘要保存并校验。

### macOS Apple Silicon 本地联调

以下命令预置 `http://127.0.0.1:18367`，适用于本机 Docker 版网页。生成的 DMG 采用本地临时签名，未公证。网页、连接器和 Docker 必须位于同一台电脑。每次构建都需要使用尚未占用的版本号。

```sh
version=0.2.1
node projects/local-device/packaging/build.mjs --version "$version" \
  --platform darwin --arch arm64 --platform-url http://127.0.0.1:18367 \
  --dev-loopback 1 --output .aistudio/device-package
mkdir -p .aistudio/device-downloads
dmg=".aistudio/device-package/$version-darwin-arm64/伯仁连接器-$version-arm64.dmg"
hdiutil verify "$dmg" && cp "$dmg" .aistudio/device-downloads/AIStudio-Connector-macOS.dmg
```

`compose.local.yaml` 将 `.aistudio/device-downloads` 只读挂载到 `/app/public/downloads`。启动网页前先放入文件，启动后可从 [本机下载地址](http://127.0.0.1:18367/downloads/AIStudio-Connector-macOS.dmg) 取得安装包。在连接设置中确认平台地址与浏览器的主机和端口完全一致。若先启动了网页且下载出现 404，重启网页服务以重新扫描静态目录。构建和下载目录均不纳入 Git。

交叉编译 Windows 版时，传入与目标系统和架构一致的预编译程序，例如 `--platform windows --arch amd64 --bore-host /absolute/path/bore-host.exe`。外部平台应使用 HTTPS，macOS 发行包需要指定签名身份，签名和公证仍须按发行流程完成。

Windows 便携版需先手动启动客户端；网页「连接此电脑」通过本机配对桥握手，本机确认后完成绑定；
「添加其他电脑」复制授权链接，在目标电脑的授权管理中添加。
本机配对桥只监听 `127.0.0.1:13005`，用于网页握手，不是服务端设备网关。
配对不等于会话执行授权。当前聊天入口完成绑定后会选择新设备并申请执行授权；确认窗口可沿用已有有效目录，不要求每次打开目录选择器。取消更换目录时，网页重验原授权及设备后继续使用原目录。

## Windows 构建与管理

在装有 Go、Rust 和 Node.js 的 Windows x64 电脑上，从仓库根目录运行 PowerShell，生成本机联调包。

```powershell
$version = '0.2.1'
node projects/local-device/packaging/build.mjs --platform windows --arch amd64 --version $version --platform-url http://127.0.0.1:18367 --dev-loopback 1 --output .aistudio/device-package
New-Item -ItemType Directory -Force -Path .aistudio/device-downloads
Compress-Archive -Path ".aistudio/device-package/$version-windows-amd64/*" -DestinationPath .aistudio/device-downloads/AIStudio-Connector-Windows.zip
```

Windows 下载入口读取 `/downloads/AIStudio-Connector-Windows.zip`。如需连接其他电脑上的服务，请将平台地址改为实际可访问的 HTTPS 地址并去掉 `--dev-loopback 1`。
版本号必须未被构建或发布使用，已有产物不覆盖。
平台地址与公开品牌由开发者打包预置，用户无需填写网关地址或 Token。

Windows 0.1.7 起按当前用户会话限制单实例，复制 exe 或切换版本共用限制。
升级时先从托盘退出旧版，再启动新包；退出或崩溃后系统释放限制。
构建器默认输出未签名便携 exe；内部分发包可在构建后使用内部证书签名并添加时间戳，随后重算 manifest 摘要。0.1.54/0.1.55 使用与 0.1.52 相同的内部证书，IT 需按包内 INSTALL.txt 部署公钥证书信任。不安装开机启动项，不注册 URL 唤起协议。

托盘授权管理在同一窗口内切换授权列表、添加授权和连接设置。
托盘不再提供全量撤销、重新配对或重复的添加授权入口；账号与会话权限统一在授权管理中操作。终止任务仅在有任务运行时显示。连接失败可在授权管理的连接设置中测试并重新保存地址。
地址历史保留，连接测试通过后才能保存；收到执行授权申请时先关闭管理窗口，
申请期间管理入口只唤回申请窗口。绑定不授予执行权限，执行确认须有有效目录；“允许执行”始终可点击，无有效目录时再打开选择器。
Windows helper 及其连接测试子进程由 Job 一起清理。

## Docker 部署

重新构建并更新 App 镜像，保留已有 App 容器 3000 端口映射即可。
反向代理需支持 `/local-device/connect` 的 WebSocket Upgrade，保留外部 Host，
HTTPS 入口传递 `X-Forwarded-Proto: https`。当前设备路由驻留单 App 进程，使用单副本。

## 验证

在仓库根目录运行以下命令。Cargo 测试检查 Rust 设备路由、授权和会话生命周期。`desktop_bridge` 用临时目录启动 Go 连接器和 Rust 宿主，检查分片读写、技能目录、并发请求及取消后的子进程清理。Go 测试使用 `BORE_HOST_TEST_BINARY` 指定的本机宿主，覆盖文件读写、命令和本地 MCP 插件。未设置该变量时会跳过需要宿主的用例。`TestRustGateway` 另需独立测试服务、临时账号和项目，详见[用例启动条件](internal/connector/rust_gateway_test.go)。

```sh
cargo test --locked -p bore-server devices::
cargo test --locked -p bore-server gateway::chat
cargo build --locked -p bore-host
export BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host"
cargo test --locked -p bore-server desktop_bridge -- --ignored
cd projects/local-device
go test ./...
go test -race ./internal/connector ./internal/executor
node --test packaging/build.test.mjs
```

检查网页的设备发现接口。

```sh
curl -X POST -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:18367/api/core/localDevice/discovery
```

检查返回的 available、协议版本与同源 gatewayUrl，再验证真实客户端认证、授权、
执行、撤销和断网重连。构建/单测通过不代表 Docker 或 Windows 实机链路已验收。


## 认证失败但平台可访问

先查看客户端是否从 `authenticating` 进入 `connecting`，不要只以 HTTP 200 判断成功。
设备认证挑战与票据由服务器计时，客户端通过 `validRemoteExpiry` 容忍最多 30 秒的服务器时钟领先；
过期、签名和一次性使用仍由服务端强制校验。初次认证与续期必须同步回归。
同账号多台设备应同时在线，只有同一个 deviceId 重连会替换自身旧连接。
详细测试、发行签名和公证步骤见 [开发手册](HANDBOOK.md)。

## 跨端联调时避免误判

- 解绑再绑定后检查当前聊天实际发送的 deviceId/grantId。浏览器保留失效目标以阻止自动退回云端，新绑定必须通过回调更新当前聊天；不能只看“设备在线”。
- 更换目录后，下一轮背景信息携带服务端有效授权的系统和默认目录。该行只描述默认位置，命令显式路径和脚本内部 cd 仍可能访问其他位置；不要通过增加常驻 prompt 掩盖状态同步错误。
- `grant_rejected` 不能解释为禁止脚本或创建进程。优先保留原始工具回执；新诊断客户端在对应平台状态目录写 `grant-diagnostics.jsonl`，需要同时更新 App 才能完整保留错误分类。Windows 诊断已随 0.1.55 发布，App 白名单尚未部署，macOS/Linux 尚未为此重新打包，旧包不保证有此文件。
- 启动后台服务时核查主命令是否已经结束：连接器会清理所管理的子进程。`Start-Process` 返回成功不代表服务能持续运行，不要绕过 Job/进程组或租约实现常驻。
- Windows 测试注意实际 PowerShell 路径、Modules、冷启动时限；具体回归方式见[开发手册的修改与验收](HANDBOOK.md#修改与验收)。

各端共用的详细行为、失败分类、发布生效范围与验收矩阵集中维护在[开发手册](HANDBOOK.md#跨端行为与实现约定)，不要把本地提交或测试通过写成已部署、已发布或已实机验收。

## 从聊天操作本地浏览器

在 AI Studio 的「我的设备」配对电脑。设备上线并显示「支持本地浏览器」后，在聊天执行环境中选择这台电脑。发送「用本地浏览器打开页面并读取内容」即可使用独立浏览器。浏览器可见，托盘可暂停操作。截图保存在项目的 `browser-screenshots` 目录。

共享现有标签页时，在 Chrome 或 Edge 的扩展管理页面加载安装包中的 `browser-extension` 目录。macOS 目录在应用包的 `Contents/Resources` 中。复制扩展 ID 后，从连接器所在目录执行：

```sh
./伯仁连接器 --register-browser chrome --browser-extension-id <扩展ID>
```

Windows 使用 `伯仁连接器.exe`，Edge 使用 `--register-browser edge`。在目标页面点击扩展按钮，发送「操作我共享的标签页」，并在本机确认授权。共享授权只覆盖选中的标签页和站点。

### 共享标签页的进程与权限

[浏览器宿主](../../crates/bore-host/src/native.rs)使用已打包的 `bore-host browser-native-host`。旧版 `browser-native-host` 文件名继续作为同一 Rust 程序的别名，交叉编译仍只需提供与源码匹配的 `--bore-host`。已有注册指向连接器时，客户端继续将浏览器的输入输出转交给 Rust。便携版每次启动会先验证内嵌程序。解除注册可运行 `./伯仁连接器 --unregister-browser chrome`，Edge 的注册互不影响。

注册只允许一个明确的扩展 ID。消息使用本机字节序的 4 字节长度前缀，单帧最多 1 MiB。macOS 和 Linux 通过当前用户的 `~/.aistudio-browser/connector.sock` 连接，目录权限须为 `0700`。Windows 仅写入当前用户的注册表，使用以该用户 SID 命名的本地管道。宿主不启动智能体，也不处理授权。共享前仍需本机确认，连接器会检查账号和授权版本。

在仓库根目录运行 `cargo test --locked -p bore-host native`，可以验证注册和协议。macOS 和 Linux 的进程测试使用临时目录。若有支持加载本地扩展的 Chrome for Testing 或 Chromium，可继续用临时配置验证从扩展发起共享、读取测试按钮、点击并重新读取的完整流程。

```sh
cargo build --locked -p bore-host
export BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host"
export FASTGPT_TEST_CHROMIUM="/absolute/path/to/chromium"
export FASTGPT_TEST_EXTENSION="$PWD/.aistudio/browser-extension-test"
cd projects/local-device
node browser-extension/build.mjs "$FASTGPT_TEST_EXTENSION"
go test -count=1 ./internal/browser/... -run 'TestChromiumLoadsConnectorExtension|TestNativeHostDelegates'
```

### 内置浏览器

构建内置浏览器包时，在现有打包命令中添加 `--embedded-runtime <Electron 发行目录>`。macOS 参数指向 `Electron.app`，Windows 指向解压的 Electron 目录并使用 NSIS 构建安装器。本机 Docker 的开发 DMG 使用上文所示的只读下载目录。

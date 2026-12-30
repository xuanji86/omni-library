<div align="center">

<img src="src-tauri/icons/128x128.png" width="88" height="88" alt="" />

# Omni Library

**一个人的数字书房。桌面离线阅读，多台设备共用你的服务器。**

[![Build](https://github.com/xuanji86/omni-library/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/xuanji86/omni-library/actions/workflows/build.yml)
[![Latest release](https://img.shields.io/github/v/release/xuanji86/omni-library?label=Release&color=e5482d)](https://github.com/xuanji86/omni-library/releases/latest)
[![macOS · Windows · Linux](https://img.shields.io/badge/macOS_%C2%B7_Windows_%C2%B7_Linux-343941?style=flat)](#下载)
[![Tauri 2](https://img.shields.io/badge/Tauri_2-253b44?style=flat&logo=tauri&logoColor=24c8db)](#开发)
[![Rust](https://img.shields.io/badge/Rust-3b3330?style=flat&logo=rust&logoColor=ffffff)](#开发)
[![React](https://img.shields.io/badge/React-213849?style=flat&logo=react&logoColor=61dafb)](#开发)
[![Docker](https://img.shields.io/badge/Docker-195aa2?style=flat&logo=docker&logoColor=ffffff)](#自部署)

简体中文 · [English](README.en.md)　 /　 [下载](#下载)　 [书目指南](docs/catalog/README.md)　 [自部署](#自部署)　 [开发](#开发)

</div>

![按系列排列的封面墙，左侧可筛选收藏、阅读进度与出版年份](docs/library-zh.jpg)

<p align="center"><sub>Omni Library 0.3.0　·　Web 深色模式　·　图中为虚构书目，首次启动为空库</sub></p>

## 从一本书开始

拖入 EPUB 或 PDF，核对书名和语言，再把它放进自己的书架。一本书的原文、译本和修订版可以归在同一部作品下，保留各自的封面与文件。拖动侧栏里的系列，封面墙会跟着重新排列。

| 想做什么 | 从这里开始 |
| --- | --- |
| 找回读到一半的书 | 从「在读」进入，按语言、系列或出版年份缩小范围 |
| 整理整套作品 | 批量补全书目信息和封面，锁定想保留的手动修改 |
| 管理多个版本 | 核对重复文件，保留不同语言和版次，从回收站恢复误删版本 |
| 在另一台设备继续整理 | 连接同一台服务器，刷新媒体库查看最新收藏与阅读状态 |

## 0.4 新功能

打开应用后，先选本机媒体库或自部署服务器，再选择电子书、电影、剧集、音乐、有声书、漫画或订阅索引。多个媒体库分别保存收藏、进度和下载配置。

- **普通云端库**支持网页浏览和编辑。请先备份服务端数据，再同时升级服务端、网页与桌面客户端。旧数据目录继续作为第一库。
- **macOS 加密配对**使用独立加密卷和内置 Git。首次配对需主动确认，包含所选库的隐藏资料和引用原件。重建默认仅取目录，文件按需下载。请独立保管备份密码并保留原件。网页登录后只能看到配对库名称和状态。
- **macOS 影片资料**支持多源候选、演员及双版封面。导入时如果勾选自动识别，明确匹配的番号会发送给外部资料站，可在确认导入前取消。普通片名及演员资料按点击查询。应用内视频组件按需安装。
- 从 0.3.3 升级时沿用正式版数据。0.4 Preview 保持独立，不会自动合并或上传。普通子库的隐藏开关只限制应用内访问。

## 下载

在下表直接下载，或打开 [最新发行版](https://github.com/xuanji86/omni-library/releases/latest) 查看更新说明和全部文件。

| 平台 | 架构 | 直接下载 |
| --- | --- | --- |
| macOS 14+ | Apple Silicon | [DMG](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-arm64.dmg) · [ZIP](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-arm64.zip) |
| macOS 14+ | Intel | [DMG](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-x64.dmg) · [ZIP](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-x64.zip) |
| Windows | x64 | [EXE](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Windows-x64.exe) · [MSI](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Windows-x64.msi) |
| Linux | x64 | [AppImage](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.AppImage) · [DEB](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.deb) · [RPM](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.rpm) |
| Web 服务端 | Linux x64 | [TAR.GZ](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Server-Linux-x64.tar.gz) |
| Docker | AMD64 · ARM64 | [从源码构建](#自部署) |

[SHA-256 校验清单](https://github.com/xuanji86/omni-library/releases/latest/download/SHA256SUMS) · [全部版本](https://github.com/xuanji86/omni-library/releases)

桌面版可以独立运行，无需安装 Docker。构建产物尚未使用发行证书签名或通过 Apple 公证。

### 桌面自动更新

从 0.3.3 起，桌面版打开媒体库后默认每天向 GitHub 检查一次新版本。检查失败不影响离线使用。你可以在「媒体库设置 → 配置」中关闭自动检查或手动检查。设置仅保存在当前设备。

发现更新时，应用会等编辑窗口关闭和下载任务结束再提示。点击「下载并安装」后，客户端会检查更新包签名及签名中的版本号，通过后安装并重启。此前版本需先手动升级一次。Web 和 Docker 服务由管理员单独更新。

### 制作与导入书目包

[查看完整指南](docs/catalog/README.md) · [下载制作工具包和示例](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Catalog-Kit.zip)

- **试用示例**　解压工具包，在「书目管理 → 书目数据包 → 选择书目包」中打开 `sample.omnicatalog`。这会切换当前公共目录，可用「恢复上一版」回退。
- **自己制作**　填写 `books.csv`，按指南运行离线脚本，可附带封面。可选填 `md5` 和 `isbn` 辅助匹配。生成的包不包含正文、来源或个人记录。
- **分享已有目录**　使用「导出公共书目」。手动新增的本机作品不会自动加入公共包。

### 电影和剧集数据包

在本机的「电影」「剧集」或「全部媒体」中打开「影视数据包」，选择普通子库导出 `.omnimedia`。可以将电影和剧集一起打包。只包含目录、演职员、季集、标签、海报、版本描述和 SHA-256。请仅分享有权分发的资料和图片。视频、字幕、路径、收藏与播放进度留在源设备。隐藏库、加密区和已导入的目录不参与导出。

在另一台设备选择文件，预览后确认导入。初次导入创建独立的目录子库。同一来源、同一子库的更新保留收藏和本机修改，冲突时可逐项改用包内资料。来源移除的作品会保留并标记。可在「影视数据包」里按子库恢复上一版。离线文件和不同配对设备的目录分开管理。

已有相同 SHA-256 的本机视频可直接跳转查看。对于配对推送的目录，iPhone 或 iPad 可选择「从 Mac 保存原件」。Mac 必须在线并仍然共享该版本，保存前会校验文件大小和内容。已保存到系统“文件”的副本由用户管理。

### 选择媒体库

| | 本机媒体库 · 默认 | 服务端媒体库 |
| --- | --- | --- |
| 打开方式 | 直接启动桌面应用 | 桌面标题旁的服务器按钮，或浏览器 |
| 数据位置 | 当前设备的应用数据目录 | 自己部署的服务器 |
| 文件操作 | 打开阅读、在文件夹中显示 | 上传文件入库，按需下载到设备 |
| 适合 | 单机使用、离线阅读 | 在多台设备间共享同一份媒体库 |

**两份媒体库相互独立。** 连接不会同步本机藏书、下载源、阅读记录或钥匙串。连接期间的修改写入服务器，断网时不会转写到本机。断开连接或完全退出桌面应用后，重新使用本机媒体库。

## 在 iPhone 和 iPad 上连接 Mac

1. 两台设备接入同一局域网。在 Mac 的「选择媒体库」页打开右上角「局域网共享」，勾选共享。默认关闭。
2. 在已安装移动客户端的 iPhone 或 iPad 上允许本地网络访问，回到首页，在「我的设备」中轻点要配对的电脑。
3. 核对两端的六位数字和设备名称，一致才在 Mac 上批准。配对后可浏览和编辑普通本机库，下载、播放托管副本和引用原件。隐藏库需在该设备另行解锁。加密存储区和加密配对库不共享。
4. 在 Mac 共享面板中可以移除设备或关闭共享。Mac 必须保持运行且网络可达。已经下载到移动设备的副本不会随撤销而消失。

**异地连接**　Mac 与 iPhone 或 iPad 都要连接同一 Tailscale 网络，并允许访问 Mac 的共享端口。优先使用局域网，建立连接失败时自动尝试 Tailscale。旧设备不必重新配对，升级两端后在同一局域网打开一次「我的设备」，或在设备的「…」中输入 Mac 共享面板里的 Tailscale 地址和端口。首次异地配对可用「添加 Tailscale 设备」，仍需在 Mac 核对配对码。Mac 要保持唤醒并开启共享。在 iPhone 或 iPad 上远程听有声书时会预读几分钟，短暂断网不影响收听。断网更久会停在最后听到的位置，恢复连接后接着播放。

在 Mac 的「局域网共享」里，按设备上的配对编号选择「推送数据包…」。设备打开首页或连接 Mac 后，点收到的提示。书目包选择本机电子书媒体库并确认导入。影视包选择本机媒体库，先预览再确认。每台设备一次可等待接收一份包，退出 Mac 应用、关闭共享或移除配对后需要重发。书目包只传公共书目和随包封面，保留本机版本和阅读记录。

移动端点击「下载到设备」后，在系统“文件”窗口选择保存位置。下载中心已就绪的文件可用「另存为…」导出。

每次发版都会为 iOS / iPadOS 18 及以上生成一份通用的未签名真机包 `Omni-Library-iOS-arm64-unsigned.ipa`，列入 `SHA256SUMS`。下载后需自行签名才能安装。

在 Apple 芯片 Mac 上安装 Xcode、Rust 和 Node.js 后运行 `npm ci`、`rustup target add aarch64-apple-ios-sim aarch64-apple-ios` 和 `rustup component add llvm-tools`。运行 `scripts/ios-sim.sh` 构建模拟器版本，或运行 `scripts/ios-build.sh ipa` 在 `target/` 生成未签名 IPA。真机开发需在 Xcode 登录自己的账号，将 `OMNI_DEVELOPMENT_TEAM`、`OMNI_DEVICE_UDID` 和独立的 `OMNI_BUNDLE_ID` 设为本机环境变量，再运行 `scripts/ios-build.sh iphoneos release`。请勿提交描述文件、证书或设备标识。

## 自部署

在仓库根目录运行以下命令。首次启动会创建独立的数据卷，默认只监听本机回环端口。

```sh
(umask 077; set -C; openssl rand -hex 32 > omni-token)
docker compose up -d --build
curl --fail http://127.0.0.1:8787/healthz
```

打开 [本机媒体库服务](http://127.0.0.1:8787)，输入 `omni-token` 文件中的令牌。桌面端填写相同的根地址和令牌即可连接。浏览器刷新或桌面进程退出后需重新输入令牌。

> [!IMPORTANT]
> **只供一个人使用。** 持有令牌的设备均可修改、删除书籍，管理来源并使用服务端已登录的账号。跨设备访问请使用可信的 HTTPS 反向代理，不要公开 HTTP 端口。妥善保管令牌，避免同时编辑同一条记录。

<details>
<summary><strong>服务配置、远程访问与备份</strong></summary>

也可以解压 Linux 服务端归档，在包含 `dist` 的目录运行以下命令。

```sh
OMNI_TOKEN_FILE=/secure/omni-token OMNI_DATA=./server-data ./omni-server
```

| 环境变量 | 默认值或用途 |
| --- | --- |
| `OMNI_TOKEN_FILE` | 令牌文件路径，优先于 `OMNI_TOKEN`。使用 32 至 256 个可打印、无空格的随机 ASCII 字符 |
| `OMNI_BIND` | 原生服务默认 `127.0.0.1:8787`，Compose 仅向宿主机回环地址发布端口 |
| `OMNI_DATA` | 原生服务默认 `server-data`，容器使用 `/data`。首次启动需独立空目录 |
| `OMNI_WEB` | 原生服务默认 `dist`，容器使用 `/web` |

- **权限**　Linux 上若容器无法读取令牌文件，单独授予 UID 10001 读权限。轮换令牌后重建容器。
- **代理**　转发 Authorization，关闭敏感日志。上传上限为文档 256 MiB、封面 20 MiB、书目包 2 GiB，按需设置代理限制与超时。
- **备份**　停服后备份整个数据卷，另行保管令牌。导出公共书目只含书目与封面，无法恢复私人文件或阅读记录。普通媒体库未提供静态加密。
- **联网**　不内置下载源。元数据查询、获取封面、账号服务及下载会按需联网。只导入可信的数据包与来源。钥匙串功能仅限 macOS 本机模式。

</details>

## 命令行和 MCP

在仓库根目录运行 `cargo install --locked --path crates/omni-cli` 安装 `omni`。默认使用当前系统账号的 Omni Library 桌面数据。使用 `omni --home /path/to/empty-directory init` 可以新建独立的空测试库。命令行成功时向标准输出写 JSON，失败时向标准错误写原因并以非零状态退出。

```sh
omni help
omni help edit
omni spaces
omni shelves
omni search --kind audiobook --limit 10
omni search --query "灯塔" --offset 0 --limit 25
omni detail --shelf main --id 900001
omni --read-only search --favorite true
```

先用 `spaces` 选择本机位置或未加密的服务端空间，再用 `shelves` 查子库 ID。默认位置是 `primary`，主电子书子库是 `main`。其他位置在命令前加 `--space ID`。作品 ID 用字符串传递，并与子库 ID 一起使用。搜索、详情内的版本和回收站默认每页 25 条，最多 100 条，下一页使用返回的 `next` 作为 `--offset`。

```sh
omni import --shelf main --path ./book.epub --title "海岛" --language 中文
omni import --shelf main --path ./book-v2.epub --replace "$SHA"
omni shelf-create --kind audiobook --name "听书"
omni import --shelf "$SHELF" --path ./01.mp3 --collection "海岛" --title "第一章 灯塔" --number 1
omni edit --shelf "$SHELF" --id "$WORK" --creator "林笙"
omni favorite --shelf "$SHELF" --id "$WORK" --value true
omni progress --shelf "$SHELF" --asset "$ASSET" --position 120
omni archive --shelf "$SHELF" --id "$WORK"
omni search --shelf "$SHELF" --archived true
omni restore --shelf "$SHELF" --id "$WORK"
```

将示例变量替换成上一步的实际 ID。`detail` 的 `assets.items` 给出文件 ID 和章节 ID。电子书导入需要语言，另加书名新建作品，或用 `--id` 导入已有作品。导入已有作品时不接受书名、作者等信息，请导入后用 `edit` 修改。`--replace` 填 `detail` 中旧版的 `sha256`，作品和语言沿用旧版，导入成功后旧版移入回收站。中途失败时两个版本都会保留，重新执行同一命令即可完成。本机音视频默认引用原文件，加 `--copy true` 托管副本。服务端导入会上传文件。桌面端和网页端在窗口重新获得焦点时会显示外部改动，有对话框打开时除外，此时请手动刷新媒体库。

- `edit` 仅修改提供的字段。电子书加 `--language 中文` 修改该语言的译名等信息，不加则修改作品本身。`chapters` 需要编辑前后的完整列表，可用 `omni chapters --json '{"shelf":"…","id":"…","before":[{"id":"…","number":1,"title":"旧名"}],"rows":[{"id":"…","number":1,"title":"序章"}]}'`。每章只列一次，`before` 与当前内容不符时拒绝保存。
- `archive` 与 `restore` 处理媒体作品。删除、合并需在 `--confirm` 中重复命令帮助指定的目标 ID。删除媒体记录保留原文件。电子书按版本使用 `trash-edition`、`trash`、`restore-edition`。主库、电子书和订阅索引不提供整库删除。
- CLI 和 MCP 均排除隐藏库、加密配对卷和加密云空间。桌面端解锁不会让命令行获得相同权限。与旧版桌面端交替操作同一本书时，等当前写入结束再编辑。

**自部署服务端**使用 `OMNI_TOKEN_FILE` 或 `OMNI_TOKEN`。远程地址须为 HTTPS 根地址，只有回环地址可以使用 HTTP。

```sh
OMNI_TOKEN_FILE="$HOME/.config/omni/token" omni --server https://library.example.org spaces
OMNI_TOKEN_FILE="$HOME/.config/omni/token" omni --server https://library.example.org --space primary shelves
```

在 Mac 首页的「本机设置 → MCP」或电子书「媒体库设置 → 配置 → MCP」中，可以开关当前用户的 MCP 访问。默认开启，以保留已有连接。关闭后，当前及新启动的 `omni mcp` 都无法发起新的工具调用，范围包括本机库、`--home` 和自部署服务器。已开始的操作会继续完成。终端 CLI 和 Codex 注册不变。旧版 `omni` 需更新并重新连接一次才能识别开关。

**MCP** 通过标准输入输出运行。可在终端用以下命令接入 Codex，其他客户端填写同一可执行文件的绝对路径和参数 `["mcp"]`。服务端连接改用 `["--server", "https://library.example.org", "mcp"]`，在客户端环境中配置令牌文件。客户端选用 `["--read-only", "mcp"]` 时只提供查询。导入文件、替换版本和手动建档仅限命令行。

```sh
codex mcp add omni-library -- "$(command -v omni)" mcp
codex mcp get omni-library
```

MCP 管理已入库的内容，工具名用下划线代替命令中的连字符。`init`、`new-book` 和 `import` 只在终端提供。工具参数不能改动服务器地址、数据库路径或凭据。删除确认参数用于核对目标，是否要求人工批准由 MCP 客户端控制。

## 开发

React 界面与 Rust 核心各维护一份。桌面端经 Tauri IPC 访问本机库，远程模式和浏览器通过同一套 HTTP 接口访问 Axum 服务。

| 模块 | 职责 |
| --- | --- |
| [src](src) | React 界面、离线与远程连接、文件选择 |
| [src-tauri](src-tauri) | 原生窗口、系统集成与桌面 HTTP 客户端 |
| [omni-core](crates/omni-core) | SQLite、书目、文件版本、封面、下载与个人记录 |
| [omni-server](crates/omni-server) | Bearer 鉴权、文件传输和 Web 静态资源 |

准备 Node.js 24、Rust 1.92 和 [Tauri 2 系统依赖](https://v2.tauri.app/start/prerequisites/)。

```sh
npm ci
npm run tauri -- dev
```

<details>
<summary><strong>构建、测试与发布检查</strong></summary>

```sh
npx playwright install chromium
bash scripts/check.sh
bash scripts/build.sh
npm run build
cargo build --locked --release -p omni-server
```

[构建流水线](.github/workflows/build.yml) 响应 main 推送、版本标签、PR 和手动运行。main 和版本标签推送会构建多架构镜像并推送到私有 GHCR。推送与应用版本一致的标签（如 `v0.4.0`）后，全部检查和构建通过才会自动发布安装包、Web 归档和 SHA-256 校验清单。

发布签名只在版本标签的发布任务中使用。维护者应在 Actions Secrets 中配置 `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，妥善离线备份原密钥。客户端只包含公钥。更换公钥会导致旧客户端无法验证新版本。每次发布附带 `latest.json`，其中包含各平台的安装包地址和签名。

提交前执行 `node scripts/check-release.mjs`，再审阅 `git diff --cached`。只允许虚构测试数据和已经核验的演示截图。不要提交私人书目、个人记录、来源清单、令牌或真实媒体库截图。

</details>

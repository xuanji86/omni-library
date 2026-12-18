# Omni Library 0.3.0

单人书库。Tauri 2 桌面端、浏览器共用 React 界面，桌面与 Web 服务共用 Rust 核心。默认空库，不附带书目、下载源、账号或访问令牌。

## 桌面

直接打开应用，默认使用本机库。无须运行服务端。原有桌面数据目录与应用标识保持不变。支持 EPUB、PDF、公共书目包、封面墙、搜索、系列排序、收藏、阅读记录、版本管理、下载中心和回收站。入库、阅读和检索本地文件可离线使用。在线刮削、下载和账号服务按需联网。

点标题旁的服务器图标，输入服务根地址和令牌。仅本机回环地址可用 HTTP，其他地址须为 HTTPS。断开或完全退出后回到本机库。两个库的内容互相独立，连接不会上传本机藏书、来源、个人记录或钥匙串。连接后导入的文件会传给服务端。断网时不会把远程修改写到本地。

## 自部署

在项目目录创建独立随机令牌，保存到自己的密码管理器。首次启动使用空的命名卷。以下命令只在令牌文件不存在时创建。

```sh
(umask 077; set -C; openssl rand -hex 32 > omni-token)
docker compose up -d --build
```

使用 http://127.0.0.1:8787 打开浏览器界面，或在桌面端连接这个地址。Linux 上若容器无法读取只读令牌文件，请为容器用户 UID 10001 单独授予读权限。远程使用时通过可信 HTTPS 反向代理转发到回环端口，转发 Authorization，按上传需要设置请求大小、超时，禁用请求体和鉴权头日志。不要公开数据卷或裸 HTTP 端口。更换令牌后重建容器。

也可解压 Linux Web 构建产物，在含 dist 的目录运行服务。首次启动使用独立的空目录，禁止与桌面程序共用数据。服务端启动时独占目录。

```sh
OMNI_TOKEN_FILE=/secure/omni-token OMNI_DATA=./server-data ./omni-server
```

默认 OMNI_BIND 为 127.0.0.1:8787，OMNI_WEB 为 dist。可用 OMNI_TOKEN 代替令牌文件。/healthz 公开版本号，/api/v1 下的操作均需 Bearer 令牌。持有令牌即拥有完整书库权限，包括修改、删除、来源管理及使用已登录的账号会话。仅供同一人可信设备使用。浏览器刷新后重新登录，桌面进程退出后清除连接。浏览器和桌面均不主动保存令牌。客户端手动刷新查看其他设备的改动，下载记录版本冲突需重新加载，其他编辑请避免同时修改同一条记录。

服务端管理下载和入库，按需下载到当前设备。上传上限为文档 256 MiB、封面 20 MiB、书目包 2 GiB。原版私人目录迁移、系统钥匙串、在文件夹显示等仅限本机模式。仅使用可信的书目包和来源。服务器不提供静态数据加密或匿名传输。完整备份需停服后备份整个数据卷，并单独保管访问令牌。导出公共书目不含个人数据。

## 构建与验证

使用 Node.js 24、Rust 1.92 和平台 Tauri 2 开发依赖。运行 npm ci、npx playwright install chromium、bash scripts/check.sh。npm run tauri dev 启动桌面开发模式。bash scripts/build.sh 在 macOS 构建本机临时签名应用。单独构建 Web 使用 npm run build 和 cargo build --locked --release -p omni-server。

推送 main、版本标签、PR 或手动运行 Actions，构建 Linux x64、Windows x64、macOS Apple Silicon / Intel 和 Linux Web 归档。main 和版本标签推送还会发布 linux/amd64、linux/arm64 容器到仓库对应的 GHCR 包。版本标签创建草稿发布。产物未经发行证书签名或公证。

提交前运行 node scripts/check-release.mjs 检查暂存区，再审阅 git diff --cached。禁止提交个人目录、验证截图、真实测试数据、来源或凭据。自动检查不能识别源码中任意形式的敏感内容。

# cfst-ddns

跨平台（Linux / macOS）通用工具：自动调用本地测速程序/脚本（如 `CloudflareSpeedTest`），解析优选结果并通过 Cloudflare v4 API 更新指定的灰云 DNS 记录（支持 `A` / `AAAA`、多 IP、多域名以及单次或守护进程模式）。

## 特性

- **零系统 TLS 库依赖**：HTTP 客户端基于 `rustls`，在各类 Linux 发行版（Debian / Ubuntu / CentOS / Alpine）可直接编译或静态部署，无需额外安装 OpenSSL 开发包。
- **全配置外置 `.env`**：测速二进制/脚本路径、运行参数、最低速度门槛、Cloudflare Token、更新域名均通过 `.env` 管理；daemon 模式下每轮自动重载 `.env`。
- **幂等且零中断更新**：先对比线上现存记录，IP 未变更时不发起写操作；IP 变更时直接原地 `PUT` 更新，需要增删时再执行 `POST`/`DELETE`。
- **异常保护**：测速前会清理旧 `result.csv` 防止误读历史结果；若测速无达标 IP（或低于 `MIN_DOWNLOAD_MBPS`），中止更新以保留当前可用 DNS。

---

## 1. 编译

在目标 Linux 服务器或本机安装 Rust 工具链后：

```bash
cargo build --release
```

生成的可执行文件位于 `target/release/cfst-ddns`。

*(如在 Debian/Ubuntu/CentOS 上跨发行版分发纯静态可执行文件，可添加 musl target 构建：`rustup target add x86_64-unknown-linux-musl && cargo build --release --target x86_64-unknown-linux-musl`，或 `aarch64-unknown-linux-musl`。)*

---

## 2. 配置 `.env`

```bash
cp .env.example .env
```

按需编辑 `.env`：

- `CFST_BIN_PATH`：测速程序或自定义脚本路径（如 `/opt/cfst/cfst` 或 `./cfst`，记得 `chmod +x`）。
- `CFST_ARGS`：传给 `cfst` 的参数（注意含空格的值需要加双引号）。
- `CFST_MANAGE_OUTPUT_ARG`：默认为 `true`，会自动追加 `-o <CFST_RESULT_CSV>`；如果你自己写的封装脚本不接受 `-o` 参数，设为 `false`。
- `MIN_DOWNLOAD_MBPS`：最低下载速度（MB/s）门槛，不达标则放弃本次更新。
- `CF_API_TOKEN`：Cloudflare API Token（最小权限：`Zone:Zone:Read` + `Zone:DNS:Edit`；如已填写 `CF_ZONE_ID` 则只需 `Zone:DNS:Edit`）。
- `CF_ZONE_NAME` / `CF_ZONE_ID`：主域名或 Zone ID（二选一即可）。
- `CF_RECORD_NAME`：要更新的灰云域名，多个域名用英文逗号分隔（如 `cfip1.example.com,cfip2.example.com`）。
- `CF_PROXIED`：优选 IP 场景必须保持 `false`（灰云仅 DNS）。
- `RUN_INTERVAL_SECONDS`：可选；设置大于 0 的秒数时进入常驻循环模式（如 `7200`）。

> **提示**：若部署机器本身开启了透明代理 / TUN（如本机 macOS 开着 Loon），请对测速程序配置直连分流规则（例如 Loon 中加入 `PROCESS-NAME,cfst,DIRECT`），避免测速流量走代理。

---

## 3. 命令行参数

```bash
# 使用当前目录或程序所在目录的 .env 执行一次
./cfst-ddns

# 指定 .env 路径
./cfst-ddns --env /opt/cfst-ddns/.env

# 跳过测速，仅测试现有 result.csv 解析（完全不请求 Cloudflare API）
./cfst-ddns --skip-speedtest --parse-only

# 完整运行并打印 DNS 变更计划，但不实际写入 Cloudflare
./cfst-ddns --dry-run

# 常驻循环模式（每 2 小时执行一次）
./cfst-ddns --interval 7200
```

---

## 4. 服务器部署方式

`deploy/` 目录下已提供常用部署模板（默认示例路径为 `/opt/cfst-ddns`）：

### 方式 A：Linux `systemd` Timer（推荐，按固定时刻运行）

```bash
sudo mkdir -p /opt/cfst-ddns
sudo cp target/release/cfst-ddns /opt/cfst-ddns/
sudo cp .env /opt/cfst-ddns/

sudo cp deploy/systemd/cfst-ddns.service /etc/systemd/system/
sudo cp deploy/systemd/cfst-ddns.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now cfst-ddns.timer

# 查看定时任务与日志
systemctl list-timers cfst-ddns.timer
journalctl -u cfst-ddns.service -n 50 --no-pager
```

### 方式 B：Linux `systemd` 常驻循环服务

```bash
sudo cp deploy/systemd/cfst-ddns-daemon.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now cfst-ddns-daemon.service
journalctl -u cfst-ddns-daemon.service -f
```

### 方式 C：Linux `cron`

参考 [deploy/cron.example](deploy/cron.example)：

```cron
30 19,21 * * * /opt/cfst-ddns/cfst-ddns --env /opt/cfst-ddns/.env >> /var/log/cfst-ddns.log 2>&1
```

### 方式 D：macOS `launchd`

参考 [deploy/launchd/com.cfst-ddns.plist.example](deploy/launchd/com.cfst-ddns.plist.example)，将其中的路径替换为你的实际路径后复制到 `~/Library/LaunchAgents/` 并 `launchctl load`。

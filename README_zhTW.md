# Serial Hub

[English](README.md)

給嵌入式板子用的跨平台 GUI 串口終端，用 Rust 寫成。

- **完整的終端**：支援 VT100/xterm，U-Boot 選單、`vi`、`top`、`menuconfig` 都能正確顯示；可以顯示中文，也能用輸入法。
- **同時管理多塊板子**：每塊板子一個分頁，用 USB 身分綁定而不是 COM 編號。板子重置或重新插拔後會自動重連。
- **完整的 log**：每個 byte 都會記錄。文字 log 加上時間戳並標明是誰送的，另外存一份原始 `.bin`。開啟 port 就自動開始記錄。
- **常駐運作**：關掉視窗後板子保持開啟、繼續記錄（Windows 和 macOS 縮到系統匣），也可以用 `--headless` 執行。
- **只在本機運作**：不開任何網路 socket，也不寫入開機自動啟動。

![主畫面：分頁、工具列、活動面板、整行輸入、狀態列](docs/screenshots/gui-main.png)

完整需求見 [docs/SPEC.md](docs/SPEC.md)，工序與驗收標準見 [docs/PLAN.md](docs/PLAN.md)（英文）。

## 進度

| 階段 | 範圍 | 狀態 |
| --- | --- | --- |
| P1 | 終端、log、多塊板子 | 完成，自動驗收已通過（[效能量測](docs/benchmarks.md)），實機驗收待測 |
| P2 | 常駐、系統匣、單一執行個體、headless | 已實作，實機驗收待測 |
| P3 | USB DFU 燒錄 | 暫停 |

## 平台

| 平台 | 版本 | 發行格式 |
| --- | --- | --- |
| Windows | 10 22H2 / 11 x64 | zip（`serial-hub.exe`） |
| Linux | Ubuntu 22.04 以上 x64（X11 與 Wayland） | tar.gz（`serial-hub` + udev rule 範例） |
| macOS | 13 以上（Apple Silicon 與 Intel） | zip（`Serial Hub.app`，universal） |

發行包放在 [Releases](https://github.com/WangHanChi/Serial-Hub/releases) 頁面。第一次執行的注意事項（SmartScreen、macOS 隔離屬性、Linux 串口權限）寫在各版本的說明裡。

## 使用

```bash
serial-hub                 # 開啟 GUI
serial-hub --list-ports    # 列出串口、USB 身分、晶片家族與權限
```

| 參數 | 作用 |
| --- | --- |
| `--minimized` | 啟動後直接縮到系統匣（Linux 沒有系統匣：直接在背景執行，再執行一次就會叫出視窗） |
| `--headless` | 不開視窗也不建系統匣，只開啟板子並記錄 log，狀態印到 stdout；按 Ctrl+C 或送 SIGTERM 會正常結束 |
| `--config <path>` | 指定設定檔 |
| `--open <board>` | 啟動後立即開啟指定板子（程式已經在跑時，請它開啟這塊板子） |
| `--list-ports` | 列出串口後結束（加 `--json` 輸出 JSON） |

設定檔位置：

- Windows：`%APPDATA%\serial-hub\config.json`
- Linux：`~/.config/serial-hub/config.json`
- macOS：`~/Library/Application Support/serial-hub/config.json`

log 預設存在「文件」資料夾下的 `serial-hub-logs`，可在「Settings → Log」修改。

介面是英文的。終端內容可以有中文，也可以用輸入法輸入。

### 用 Win+R 啟動（Windows）

Serial Hub 不需要安裝。把 `serial-hub.exe` 放在固定的資料夾，再把這個資料夾加進你帳號的環境變數 `Path`，Win+R、命令提示字元和 PowerShell 就都能直接執行它。不需要系統管理員權限。

1. 建立 `%LOCALAPPDATA%\Programs\serial-hub` 資料夾（在檔案總管的網址列輸入這個路徑就能進去），把 `serial-hub.exe` 放進去。
2. 按 Win+R，執行 `rundll32 sysdm.cpl,EditEnvironmentVariables`。
   1. 在「使用者變數」選 `Path`，按「編輯」。
   2. 按「新增」，輸入 `%LOCALAPPDATA%\Programs\serial-hub`。
   3. 每個視窗都按「確定」關閉。
3. 按 Win+R，輸入 `serial-hub` 後按 Enter。如果找不到程式，登出再登入一次。

同一個設定檔只會跑一個 serial-hub，所以：

- 程式已經縮在系統匣時，用 Win+R 執行 `serial-hub` 會叫回原本的視窗。
- 執行 `serial-hub --open board-A` 會開啟 board-A。

更新版本時，用新的 exe 覆蓋同一個資料夾裡的舊檔就好。設定檔在 `%APPDATA%\serial-hub`，不會受影響。

如果只想讓 Win+R 找得到程式，不想改 `Path`，可以改成在 App Paths 登記（在 PowerShell 執行，只影響你的帳號）：

```powershell
New-Item "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\serial-hub.exe" -Value "$env:LOCALAPPDATA\Programs\serial-hub\serial-hub.exe" -Force
```

這只是告訴 Win+R 程式在哪裡，不會讓它開機自動啟動。

### Log

```
[2026-11-29 12:00:01.123] U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)
[2026-11-29 12:00:05.456] >>> [USER] printenv bootcmd
[2026-11-29 12:00:05.470] bootcmd=run mmcboot
[2026-11-29 12:01:10.002] --- [SYS] port disconnected, waiting to reconnect
```

- 每塊板子每次開啟 port 會建一組檔案：`board-A_<時間>.log`（文字）和 `.bin`（原始 byte）。
  - 超過大小上限時，續寫到 `_001`、`_002`… 等檔案。
  - 超過保留天數的檔案會自動刪除。
- 打的字會整理成每個指令一行 `>>> [USER]`。
  - 按鍵寫成符號（`←`、`⌫`、`<Home>`），Ctrl+C 寫成 `^C`。
  - 在行中間改字時，記錄的是畫面上最後看到的結果。
- 開關 port、DTR/RTS、Break 等操作記成 `>>> [USER] 〔DTR=1 RTS=-〕`。

### 沒有板子也能試用

```bash
scripts/demo/run-demo.sh                 # 用 socat 建假板子（需要 socat 與 python3）
cargo run -p serial-hub -- --config /tmp/serial-hub-demo/config.json
```

- board-A 是假的 U-Boot：倒數時按任意鍵停下，輸入 `help` 看指令。
- board-B 是你本機的 bash。
- board-C 是另一塊假 U-Boot。

### 常駐與開機啟動

- **Windows、macOS**：關掉視窗會縮到系統匣，串口和 log 繼續運作。
  - 系統匣選單可以叫回視窗、查看每塊板子的狀態，或結束程式。
  - 左鍵點圖示也會叫回視窗。
- **Linux**：沒有系統匣。關掉視窗時會問你要「Quit」（結束）還是「Keep running」（在背景繼續執行）。
  - 可以記住這個選擇，之後在「Settings → General」修改。
  - 在背景執行時，再執行一次 `serial-hub` 就會叫回視窗。
- **同一個設定檔只會有一個 serial-hub 在跑**：再次啟動時會叫回原本的視窗（加了 `--open` 就請它開啟那塊板子），然後自己結束。
  - 這樣兩個程式不會搶同一個串口。
  - 用不同的 `--config` 可以同時跑好幾個。

Serial Hub 不會自己設定開機啟動。需要的話請手動設定：

- **Windows**：
  1. 按 Win+R，輸入 `shell:startup` 開啟啟動資料夾。
  2. 在裡面建立 `serial-hub.exe` 的捷徑。
  3. 在捷徑的「目標」最後加上 ` --minimized`。
- **macOS**：「系統設定 → 一般 → 登入項目」，加入 `Serial Hub.app`。
- **Linux 桌面**：建立 `~/.config/autostart/serial-hub.desktop`：

  ```ini
  [Desktop Entry]
  Type=Application
  Name=Serial Hub
  Exec=/path/to/serial-hub --minimized
  ```

- **沒有桌面的 Linux 主機**：用 systemd 使用者服務執行 `--headless`。`systemctl --user stop` 送出的 SIGTERM 會關閉串口並把 log 寫完：

  ```ini
  # ~/.config/systemd/user/serial-hub.service
  [Unit]
  Description=Serial Hub
  [Service]
  ExecStart=/path/to/serial-hub --headless
  Restart=on-failure
  [Install]
  WantedBy=default.target
  ```

  執行 `systemctl --user enable --now serial-hub` 啟用。如果登出後也要繼續跑，再執行 `loginctl enable-linger "$USER"`。

在 Windows 上從命令提示字元或 PowerShell 執行 `--headless`、`--list-ports` 時，輸出會印在同一個視窗裡。

### 在公司電腦上使用

Serial Hub 的設計考慮了公司電腦的資安檢查：

- **不使用網路**：不監聽，也不連線任何網路 socket。唯一的程序間通訊是「單一執行個體」用的本機通道：
  - Windows 用 named pipe `\\.\pipe\serial-hub-…`，會拒絕遠端連線。
  - Linux 和 macOS 用使用者資料目錄裡的 Unix domain socket。
- **不常駐系統**：不寫登錄檔的 Run 機碼，也不建排程工作或 launch agent。
- **不需要安裝或系統管理員權限**：就是一個靜態連結的執行檔。

發行版沒有程式碼簽章，第一次執行時 Windows SmartScreen 會顯示「Windows 已保護您的電腦」，按「其他資訊」→「仍要執行」即可。如果公司政策會擋下載的未簽章程式，可以自己編譯，方法見下面的「開發」。

### Linux 串口權限

```bash
sudo usermod -aG dialout "$USER"   # 重新登入後生效
```

或安裝 Linux 發行包裡附的 `99-serial-hub.rules`，安裝方法寫在檔案裡。

## 開發

需要 Rust stable（版本見 `rust-toolchain.toml`）。

```bash
cargo run -p serial-hub         # 平常開發用的 debug 版
cargo build --profile dist      # 含 LTO 的發行版（CI 打包用這個）
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
scripts/bench.sh                # 吞吐與延遲量測（結果見 docs/benchmarks.md）
```

在 Linux 上編譯 GUI 需要這些系統套件：

```bash
sudo apt install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgtk-3-dev
```

在 Windows 上：

1. 用 rustup 安裝 Rust，使用預設的 MSVC 工具鏈。
2. 執行 `cargo build --profile dist`。
3. 執行檔在 `target\dist\serial-hub.exe`。

CI、發行步驟與專案結構見英文版 [README.md](README.md)。

## 授權

[MIT](LICENSE)

# PC Pen Tablet（Steps 1〜3 実装済み）

ローカル HTTPS サーバー（Rust / `axum` + `mkcert`）と WebRTC（H.264 + DataChannel）を使って、
PC の画面を Android タブレットのスタンドアロン Web アプリ（PWA）へ超低遅延配信し、
タッチ／ペン操作を PC のマウス操作（絶対座標・クリック／ドラッグ）に変換するツールです。

---

## 実装済み機能（Steps 1〜3）

- **Step 1（HTTPS サーバー & PWA）**
  - `axum` + `axum-server (rustls)` によるローカル HTTPS サーバー
  - `mkcert` 証明書対応スクリプト（Windows / macOS / Linux）
  - Android Chrome から「ホーム画面に追加」できる PWA 構成（`manifest.json` / `sw.js` / アイコン）
- **Step 2（タッチ座標 → PC マウスエミュレーション）**
  - WebRTC DataChannel（`ordered: true`）で正規化座標 `(0.0..1.0)` を送信
  - 専用スレッドの `enigo` で絶対座標移動・左クリック／ドラッグ・右クリック・ホバーを実行
  - `object-fit: contain` の黒帯（レターボックス）を除いた正確な座標変換
  - 切断・フォーカス喪失時に左ボタンを自動解放（押しっぱなし防止）
  - マルチタッチ（手のひら等）が主ストロークを乗っ取らないよう主ポインター追跡
  - タッチ位置のリング表示・入力モード切替（描画 / 移動 / 右クリック）
- **Step 3（WebRTC リアルタイム画面配信）**
  - `xcap` 画面キャプチャ → BT.601 I420 変換（色線のにじみを抑える 2×2 クロマ平均）→ OpenH264（`ScreenContentRealTime`）
  - `webrtc-rs` の `TrackLocalStaticSample` による H.264 配信
  - RTCP PLI / 接続開始時 / バックプレッシャー時の自動 IDR キーフレーム要求
  - Chromium 系低遅延オプション（`playoutDelayHint = 0`, `jitterBufferTarget = 0`）
  - リアルタイム統計表示（解像度 / FPS / ビットレート / RTT）

---

## フォルダ構成

```text
pc-pen-tablet/
├── Cargo.toml
├── README.md
├── certs/                  # mkcert で生成した cert.pem / key.pem を配置
├── scripts/
│   ├── setup-certs.ps1     # Windows 用証明書生成スクリプト
│   └── setup-certs.sh      # macOS / Linux 用証明書生成スクリプト
├── src/
│   ├── main.rs             # 設定・HTTPS サーバー・起動導線
│   ├── state.rs            # 共有ステート
│   ├── signaling.rs        # WebRTC API・/api/offer シグナリング・DataChannel
│   ├── video.rs            # 画面キャプチャ・I420 変換・OpenH264 エンコード
│   └── input.rs            # マウスエミュレーション専用スレッド (enigo)
└── web/
    ├── index.html
    ├── style.css
    ├── app.js
    ├── manifest.json
    ├── sw.js
    ├── icon.svg
    ├── icon-192.png
    └── icon-512.png
```

---

## 必要なもの

1. **Rust ツールチェーン**（`rustup` / `cargo`）
2. **`mkcert`**
   - Windows: `winget install FiloSottile.mkcert`（または `choco install mkcert`）
   - macOS: `brew install mkcert`
   - Linux: パッケージマネージャーまたは GitHub Releases から導入
3. **ビルド時の補足**
   - **Windows**: `openh264` のビルドで `nasm` があると高速なアセンブリ版がビルドされます（`winget install NASM.NASM` など）。
   - **Linux (X11)**: `libxdo-dev` や `libxcb1-dev` など `enigo` / `xcap` が依存する開発パッケージが必要になる場合があります。
4. PC と Android タブレットが**同じローカルネットワーク（Wi-Fi）**に接続されていること。

---

## セットアップ手順

### 1. HTTPS 証明書を作る（`mkcert`）

プロジェクトのルートディレクトリで実行します。

- **Windows (PowerShell):**
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts\setup-certs.ps1
  ```
- **macOS / Linux:**
  ```bash
  chmod +x scripts/setup-certs.sh
  ./scripts/setup-certs.sh
  ```

成功すると `certs/cert.pem` と `certs/key.pem` が作成され、端末にインストールすべき `rootCA.pem` のパスが表示されます。

### 2. Android タブレットに `rootCA.pem` をインストールする

1. 表示された `rootCA.pem` を Android 端末にコピーします（ファイル選択できない場合は拡張子を `.crt` にコピーしても OK）。
2. Android の「設定」→「セキュリティ（とプライバシー）」→「暗号化と認証情報」→「証明書のインストール」→「**CA 証明書**」から選択してインストールします。
   - ※端末や OS バージョンによって項目名が少し異なります。

### 3. PC 側サーバーを起動する（必ず `--release`）

H.264 エンコードと I420 変換の速度を確保するため、必ず `--release` で起動してください。

```bash
cargo run --release
```

起動すると以下のような URL が表示されます：

```text
PC Pen Tablet server (Steps 1-3) is running!
  Local URL   : https://localhost:8443
  Android URL : https://192.168.x.x:8443
  Stream      : 1920x1080 -> 1920x1080 @ 30fps (6000 kbps)
```

> **Windows ファイアウォールの注意**: 初回起動時に確認ダイアログが出たら、**プライベート ネットワーク**へのアクセスを許可してください（TCP `8443` と WebRTC 用 UDP ポート）。

### 4. Android で開く & PWA 化する

1. Android の Chrome で `https://<PCのIPアドレス>:8443` を開きます。
2. 警告が出ずに開いたら、Chrome 右上メニュー →「**ホーム画面に追加**」→ アプリとして追加します。
3. 「**接続して開始**」をタップすると PC 画面が表示され、お絵かきソフトを操作できます！

---

## 環境変数による調整（任意）

起動前に環境変数を指定すると動作を調整できます。

| 環境変数 | デフォルト | 説明 |
|---|---|---|
| `BIND_ADDR` | `0.0.0.0:8443` | 待受アドレス・ポート |
| `MONITOR_INDEX` | プライマリ自動選択 | 複数ディスプレイ時に番号指定（`0`, `1`, ...） |
| `MAX_WIDTH` | `1920` | 配信の最大横幅（`0` で原寸。Wi-Fi が重い時は `1280` がおすすめ） |
| `FPS` | `30` | 目標フレームレート（例: `60` / `30` / `20`） |
| `BITRATE_KBPS` | `6000` | H.264 ビットレート kbps（例: `4000`〜`10000`） |
| `KEYFRAME_INTERVAL_SECS` | `2` | 定期 IDR キーフレーム間隔（秒） |
| `CERT_PATH` / `KEY_PATH` | `certs/cert.pem`, `certs/key.pem` | 証明書パス |
| `WEB_DIR` | `web` | 配信する Web アセットのディレクトリ |

PowerShell での例：
```powershell
$env:MAX_WIDTH=1280; $env:FPS=30; $env:BITRATE_KBPS=4500; cargo run --release
```

---

## トラブルシューティング

- **画面が真っ暗 / 接続中から進まない**
  - PC のファイアウォールで UDP が遮断されていないか確認してください。
  - ルーターの「プライバシーセパレーター / AP アイソレーション」が有効だと PC ⇔ タブレット間通信ができません。
- **Android で「この接続ではプライバシーが保護されません」が出る**
  - `rootCA.pem` のインストールがまだか、PC の IP アドレスが変わっています。IP が変わった場合は `setup-certs` スクリプトを再実行してください。
- **動作がカクつく / 遅延が大きい**
  - `cargo run`（debug ビルド）ではなく **`cargo run --release`** で起動しているか確認してください。
  - 5GHz Wi-Fi を使うか、`MAX_WIDTH=1280` / `BITRATE_KBPS=4000` に下げて試してください。
- **Windows でカーソル位置が少しズレる**
  - マルチモニター環境ではプライマリモニターを原寸表示で使うと最も安定します。`MONITOR_INDEX` とディスプレイ拡大率（DPI スケール）も確認してください。
- **Step 4（次の拡張予定）**
  - 動的ズーム・パン（クライアント拡大＋サーバー側 ROI クロップ配信）を追加する際は、`video.rs` の `fill_from_rgba` に `(crop_x, crop_y, crop_w, crop_h)` を渡し、`input.rs` / `app.js` に ROI 座標変換を組み込みます。

---

## GitHub Actions で Windows x64 用 `.exe` をビルドする（Rust 環境不要）

手元の PC（ARM 環境など）に Rust を入れなくても、同梱の `.github/workflows/build.yml` を使って GitHub 上で Windows x64 向けリリースバイナリを自動ビルドできます。

1. GitHub で新しいリポジトリ（Private 可）を作成し、このフォルダの中身をルート直下にアップロードします（`Cargo.toml`、`src/`、`web/`、`scripts/`、`.github/` が並ぶ状態）。
   - ※ブラウザのドラッグ＆ドロップでアップロードすると `.github/` や `.gitignore` の隠しフォルダ・ファイルが抜けることがあります。アップロード後にトップ画面で `.github` フォルダが見えない場合は、`Add file` → `Create new file` から `.github/workflows/build.yml` を手動で作成して内容を貼り付けてください。
2. `Actions` タブで **Build Windows x64** の完了（緑チェック）を待ちます（初回は数分かかります。手動実行したい場合は `Run workflow`）。
3. 実行結果画面下部の **Artifacts** から `pc-pen-tablet-windows-x64` をダウンロードし、メイン機（Windows x64）で展開します。
4. 展開フォルダで `powershell -ExecutionPolicy Bypass -File scripts\setup-certs.ps1` を実行して証明書を作り、表示された `rootCA.pem` を Android タブレットにインストールします。
5. `start.bat` をダブルクリック（または `pc-pen-tablet.exe` を実行）してサーバーを起動します。

# Windows Computer Use

<p align="center">
  <a href="README.md">English</a> |
  <a href="README.zh-CN.md">简体中文</a> |
  <strong>日本語</strong> |
  <a href="README.fr.md">Français</a> |
  <a href="README.de.md">Deutsch</a>
</p>

> **軽量・高精度・コンテキスト消費を抑えた Windows ネイティブデスクトップ自動化 MCP エンジン**  
> デフォルトはオーバーヘッドゼロの純粋な PC 操作。チュートリアル動画や操作マニュアルが必要なときだけ、擬人化カーソル録画・赤枠番号付きスクリーンショット・音声ナレーション・Word 手順書出力をオンデマンドで有効化できます。

[![Python 3.11+](https://img.shields.io/badge/Python-3.11%2B-3776AB?logo=python&logoColor=white)](pyproject.toml)
[![Platform Windows](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows&logoColor=white)](src/win_cu)
[![MCP Ready](https://img.shields.io/badge/Protocol-MCP-10B981)](src/win_cu/mcp_server.py)
[![Tests](https://img.shields.io/badge/Unit%20Tests-11%20Passed-22C55E)](tests/test_core.py)

---

## 実測デモ（GeoScene Pro 6.1 + VS Code + Chrome 3 アプリ横断・完全 GUI 操作）

以下のスクリーンショットはすべて **100% 純粋な GUI 操作の実録** です（バックグラウンドの抜け道スクリプトは一切使わず、エージェントが衛星画像上に管路とバルブを作図 → ジオプロセシングパネルで 9 つのツールを順次実行してパブリック公開 → VS Code に切り替えて ArcGIS JS 4.30 コードをライブ入力 → ブラウザで 9 要素 / 4 管路のハイライトを検証）：

| 1. GeoScene Pro での衛星画像沿い管路作図＆スナップ | 2. 純 GUI によるトポロジ検証とトレースネットワーク構築 |
| :---: | :---: |
| ![GeoScene Pro Road Tracing](docs/assets/01_pro_road_tracing.jpg) | ![GeoScene Pro Pure GUI Geoprocessing](docs/assets/02_pro_pure_gui_gp.jpg) |
| **3. VS Code へ切り替えて ArcGIS JS 4.30 をライブ実装** | **4. ブラウザで即時トレース解析＆ハイライト（155 ms）** |
| ![VS Code Live Coding](docs/assets/03_vscode_live_coding.jpg) | ![Chrome Live Trace Highlight](docs/assets/04_web_trace_result.jpg) |

> サニタイズ済みフロントエンド・解説スライド・純 GUI 実行サンプル 👉 [`examples/geoscene-trace-demo/`](examples/geoscene-trace-demo/)

---

## なぜこのエンジンなのか？主な技術的強み

従来の Computer Use 実装の多くは「1 クリックごとにフル解像度スクリーンショットを LLM に送り、ピクセル座標を推測する」方式のため、**GeoScene Pro / ArcGIS Pro、CAD、Office、動画編集ソフト** のような重量級 Windows アプリでは、10 ステップほどでコンテキスト枯渇・高 DPI 座標ズレ・マルチバイト文字入力失敗・極端な遅延が起きます。

**`windows-computer-use` は Windows OS レイヤーから最適化しています：**

1. **セマンティック × ビジュアルのハイブリッド位置特定（盲目的な座標推測を排除）**
   - **Per-Monitor DPI Aware V2 + DWM 拡張フレーム境界**：125% / 150% スケーリング時の座標ズレや 7px ウィンドウ影オフセットを根絶。
   - **キャッシュ高速化 UI Automation（`UIAutomationCore.dll`）**：WPF / Electron の冗長なノードを枝刈りし、同一 PID のポップアップやコンテキストメニューを捕捉、アイコンの `HelpText` やチェックボックス状態まで取得。
   - **ネイティブ WinRT OCR ＋ 画像ゼロのセマンティックツール**：`desktop_find_text` / `desktop_click_text` / `desktop_wait_text` がローカルで文字を検出・クリックするため **画像トークン消費ゼロ**。あいまい一致や単語単位の精密な矩形抽出にも対応。
2. **DeepSeek スタイルの永続 Python 実行環境（`desktop_run_code`）**
   - `cua` オブジェクトを永続 REPL に常駐させ、ループ・条件分岐・画面安定待機・アプリ切替を **従来の 20 往復から 1 回のツール呼び出しに圧縮**。`inspect()` で必要なテキストや ROI 切り出し画像だけを選択的に返却し、コンテキスト爆発を防ぎます。
   - エラー時には押下中のキー・マウスボタンを自動で逆順解放。物理キルスイッチ（画面左上隅へ移動 / `Pause` / `Ctrl+Alt+Shift+Q`）でいつでも手動介入可能。
3. **完全な日本語・中国語・Unicode 入力**：`SendInput(KEYEVENTF_UNICODE)` とクリップボード退避付き貼り付けにより、長いファイルパスやマルチバイト引数も文字化けゼロで入力。
4. **明確なレイヤー分離：デフォルトは純粋操作、録画・出力は完全オプトイン**
   - 通常ツール（`desktop_click` / `desktop_type` / `desktop_run_code`）は **録画なし・音声なし・減速なし** のフルスピード実行。
   - 明示的に `desktop_demo(action="start", ...)` を呼び出した場合のみ、3 次ベジェ曲線の擬人化カーソル、StackShot 風赤枠番号付き PNG、ffmpeg `1920×1040@30fps` 録画、Word 手順書（`manual.docx`）、1 行 24 文字以内の ASS/SRT 字幕、任意の TTS ナレーションが有効化されます。各出力は個別のブールフラグ（`record_video`、`tts_voice`、`build_docx`、`mux_audio`、`burn_subtitles`）で自由に制御可能です。

---

## 操作スピード実測ベンチマーク

重量級 GIS ソフト **GeoScene Pro 6.1**（複雑な WPF UI）から **Chrome**・**VS Code** まで横断する 3 幕フルスタック検証での実測値（管路 4 本＋バルブ 5 点の作図、トポロジ検査ツール 5 種、トレースネットワーク＆ブランチバージョニングツール 4 種、Web レイヤー公開、VS Code での 30 行超ライブコーディング、ブラウザ動作検証）：

| ステージ / 操作 | 純 GUI 実測時間 | 備考 |
|---|---:|---|
| 単発 UIA 探索 / WinRT OCR テキスト特定 | **約 50 – 350 ms** | 局所 ROI 切り出し、全画面画像トークン不要 |
| Act 1：衛星画像上の管路 4 本＋バルブ 5 点作図 | **80.5 秒** | スナップ待機・擬人化カーソル移動込み |
| Act 2：ジオプロセシング 9 ツール実行＋パブリック公開 | **約 4 – 6 分** | `clear_first=True` による 1 ステップ入力で約 3 倍高速化 |
| Act 3：VS Code ライブ実装＋Chrome リロード＆検証 | **63.0 秒** | ウィンドウ間のシームレスなフォーカス切替 |
| **3 幕フルワークフロー純デスクトップ操作合計** | **9 分 12 秒**（解説待機込み）<br>**約 6 – 7 分**（通常自動ペース） | **熟練 GIS エンジニアの手動操作と同等のスピード**で完全再現可能 |

---

## MCP ツール一覧（全 16 ツール）

- **ウィンドウ＆認識**：`desktop_windows`、`desktop_observe`（Set-of-Marks / 1:1 ROI ズーム / 0..1000 グリッド / フレーム差分重複排除）
- **画像ゼロのセマンティック操作**：`desktop_find_text`、`desktop_click_text`、`desktop_wait_text`
- **高精度入力＆制御**：`desktop_click`、`desktop_type`、`desktop_hotkey`、`desktop_drag`、`desktop_scroll`、`desktop_batch`、`desktop_wait`、`desktop_clipboard`
- **ステートフル長期オーケストレーション**：`desktop_run_code`、`desktop_reset`
- **オプトイン録画 / マニュアル出力（既定 OFF）**：`desktop_demo`（`start` / `step` / `narrate` / `stop` / `status`）

---

## クイックスタート

### 1. インストール（Windows 10/11 + Python 3.11+）

```powershell
git clone https://github.com/gongzhang9396-ui/windows-computer-use.git
cd windows-computer-use

python -m venv .venv
.\.venv\Scripts\Activate.ps1

# コアのデスクトップ操作エンジンのみ導入（通常利用におすすめ）
pip install -e .

# オプション：Word 手順書（.docx）出力を有効にする場合
pip install -e ".[demo]"
```

> 動画録画や音声合成出力を利用する場合は、`ffmpeg` を `PATH` に通しておいてください（例：`winget install Gyan.FFmpeg`）。

### 2. MCP サーバー登録

[`plugin/mcp_config.json`](plugin/mcp_config.json) を参考に、お使いの MCP クライアント（Antigravity / Claude Desktop / Cursor 等）へ登録します：

```json
{
  "mcpServers": {
    "windows-computer-use": {
      "command": "C:\\path\\to\\windows-computer-use\\.venv\\Scripts\\python.exe",
      "args": ["-m", "win_cu.mcp_server"],
      "env": {
        "PYTHONIOENCODING": "utf-8",
        "PYTHONUTF8": "1"
      }
    }
  }
}
```

### 3. （任意）ローカル TTS 認証情報の設定（リポジトリには含めません）

`desktop_demo` モードで音声ナレーションやボイスクローンを利用する場合のみ設定します：

- 方法 A：環境変数 `MIMO_API_KEY` を設定
- 方法 B：`%USERPROFILE%\.win_cu_secrets.json` を作成：
  ```json
  {
    "mimo_api_key": "YOUR_API_KEY_HERE",
    "default_voice_ref": "C:\\path\\to\\your_reference_voice.wav"
  }
  ```

### 4. ユニットテストの実行

```powershell
python -m unittest discover -s tests -v
```

---

## ディレクトリ構成

```text
windows-computer-use/
├── src/win_cu/               # コアエンジン（Win32 DPI / UIA / WinRT OCR / 永続 REPL / 任意 Demo 録画）
├── plugin/                   # Antigravity / MCP プラグイン設定・ルール・Skill 定義
├── tests/                    # コアユニットテスト（11 件）
├── benchmarks/               # GeoScene Pro 3D 白モデル検証用スクリーンショット
├── docs/assets/              # サニタイズ済みデモ切抜き画像
├── examples/
│   └── geoscene-trace-demo/  # 3 アプリ横断・純 GUI トレースネットワーク実践サンプル（脱敏済み）
└── pyproject.toml
```

---

## セキュリティと適用範囲

- **権限昇格の禁止**：管理者権限（UAC / UIPI）ウィンドウに遭遇した場合は `ADMIN_UIPI_BLOCKED` を返却し、OS の保護境界を迂回しません。
- **シークレット完全除外**：API キー、`.sde` 接続ファイル、個人の音声データ、社内ホスト名はリポジトリに一切含まれません。
- **得意領域と境界**：業務系デスクトップソフトのフォーム・メニュー・ツール実行・アプリ間連携・スナップ補助付き作図に極めて強い一方、ピクセル単位のフリーハンド精密レタッチ用途には適しません。

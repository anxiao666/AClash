# AClash

Lightweight Windows tray client for [mihomo](https://github.com/MetaCubeX/mihomo).

## What it does

- Start/stop and configure the mihomo core
- Import multiple airport Clash/Mihomo YAML subscriptions (URL or local file)
- Import company WireGuard config separately
- Selectable policy groups (公司 / 国内 / 国外 / Final) + custom routing rules
- Manual PROXY node selection and concurrent latency testing
- System proxy & TUN mode toggle (TUN requires Administrator)
- Real-time traffic speed, outbound IP check, and logs

## Develop

Requirements:

- Node.js 20+
- Rust stable
- Visual Studio Build Tools (MSVC)
- WebView2 runtime

```bash
npm install
npm run download-core
npm run tauri dev
```

`download-core` places `mihomo.exe` at `src-tauri/resources/mihomo.exe`.

On Windows, use an MSVC developer environment (Visual Studio Build Tools) before `tauri dev/build`.

## Build

```bash
npm run tauri build
```

If release builds OOM on low-memory machines, use debug:

```bash
npm run tauri build -- --debug
```

## Data directory

`%APPDATA%\AClash\`

Legacy data from `%APPDATA%\mihomo-lite\` is migrated automatically on first launch.

# Patch GPUI for zero-copy video on Windows

Upstream GPUI has no `surface()` path on Windows. A Windows Viewer can only read each decoded frame back to the CPU and upload it with `img()`. That costs about +20 points of a core and +10 points of 3D per 1080p60 Share, and a Room can show up to 7 Shares at once. Rudá therefore carries a small `gpui_windows` patch on its pinned Zed rev. The patch adds a Windows `paint_surface` that draws an NV12 `ID3D11Texture2D` with the same contract as the Metal path (NV12 full range, BT.601 full-range matrix). It also exposes GPUI's D3D11 device and adapter, so MF/DXVA decode runs on that device and the decoded texture is drawn with no copy. The patch is offered upstream and dropped once Zed merges an equivalent.

## Considered Options

- **Keep `img()`**: no fork, but the CPU and GPU cost grows with the grid, against the standing priority (latency > CPU/GPU/battery).
- **Render Shares outside GPUI** (child swap-chain or DirectComposition visual): no fork, but the video would cover the GPUI overlays on tiles (hover fullscreen/pop-out, relayed and paused states), and its z-order would have to be kept in sync with GPUI's own composition tree.

## Consequences

- The `img()` CPU path stays behind the same render seam as a fallback. It covers a texture that can't be drawn zero-copy and a GPUI bump that breaks the patch.
- Any change of colour contract (e.g. BT.709) must change the macOS and Windows paths together.

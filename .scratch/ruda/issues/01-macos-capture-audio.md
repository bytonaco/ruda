# macOS screen and per-app audio capture from Rust

Type: research
Status: resolved
Blocked by: none

## Question

How can a Rust app on macOS enumerate and capture displays, single windows and whole applications, and capture audio per application so the user can switch individual apps on and off? Cover: ScreenCaptureKit (content filters, frame delivery, pixel formats, cursor capture, excluding Rudá itself), Core Audio process taps (macOS 14.2+) vs ScreenCaptureKit audio, the minimum macOS version each feature needs, the TCC permissions involved (Screen Recording, audio capture), and the state of Rust bindings (`screencapturekit` crate, `objc2` family). Note the zero-copy path (IOSurface/CVPixelBuffer) into a hardware encoder.

## Answer

- **Video**: ScreenCaptureKit (macOS 12.3+) enumerates displays, windows and apps (`SCShareableContent`) and captures them through `SCContentFilter`: a single window (`desktopIndependentWindow`), a whole display, or a display limited to chosen apps. Filters and config change live (`updateContentFilter`/`updateConfiguration`). Rudá excludes itself with `excludingApplications: [self]` plus `excludesCurrentProcessAudio` (13.0). `NSWindow.sharingType = .none` is not honoured on 15.4+. The cursor is baked into frames (`showsCursor`, 12.3). `showMouseClicks` needs 15.0. Frames arrive only on change (`idle` status otherwise), with `dirtyRects`. `queueDepth` is 3–8, and surfaces must be released within `minimumFrameInterval × (queueDepth−1)`.
- **Zero copy**: set `pixelFormat = 420f`. Pass the IOSurface-backed `CVPixelBuffer` straight to `VTCompressionSessionEncodeFrame` (low-latency rate control from 11.3). The same buffer feeds GPUI's `surface()` element, which only accepts `420f`.
- **Per-app audio**: SCK audio (13.0) is filtered only at the app level and is tied to the video filter: a window Share carries that whole app's audio, and muting an app also hides its windows. Core Audio process taps (**14.2+**) are independent of video. They work from a process include list or exclude list, the list can be edited on a live tap via `kAudioTapPropertyDescription`, and `kAudioProcessPropertyIsRunningOutput` shows who is playing. From **26.0** taps can target apps by bundle ID and re-attach when an app relaunches (`isProcessRestoreEnabled`). Taps are the natural fit for per-app toggles.
- **Permissions**: Screen & System Audio Recording (`NSScreenCaptureUsageDescription`) covers video and SCK audio. On 15+ there is also a monthly "bypass the system private window picker" re-confirm, unless Rudá uses `SCContentSharingPicker` (14.0) or the Apple-granted Persistent Content Capture entitlement (likely unavailable to self-signed builds). Taps need a separate system-audio-recording grant (`NSAudioCaptureUsageDescription`, 14.2), and there is no API to check or request it ahead of time: a denied tap just returns silence. Grants survive updates only with a stable signing identity (designated requirement), so ad-hoc signing would re-prompt on every update.
- **Rust**: the objc2 family (0.3.2: `objc2-screen-capture-kit`, `-core-audio` incl. 26.0 tap APIs, `-core-media`, `-core-video`, `-video-toolbox`) covers everything and is what Zed's GPUI already uses (`=0.3.2`), but it is raw `unsafe` bindings. `screencapturekit` 12.0.1 is a safe, async wrapper built on a Swift bridge with its own CF types, and has no taps or VideoToolbox. `cidre` 0.30.1 covers SCK, taps and VT, with its own type system.
- **Min macOS**: 12.3 for video, 13.0 for SCK audio, 14.0 for the picker, 14.2 for taps, 14.4 for current-process content, 15.0 for click highlight/HDR, 26.0 for bundle-ID taps.
- **Open risks**: mapping multi-process apps (browser and Electron helpers) to tap processes; taps failing silently (denied permission, and a 26.5-beta report of buffers turning to zeros); monthly re-consent unless the system picker is used; whether TCC grants survive self-signed auto-updates; window edge cases (minimised, full-screen, closed).

Findings: ../research/macos-capture-audio.md

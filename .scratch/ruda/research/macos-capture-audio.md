# macOS screen and per-app audio capture from Rust

Research for [issue 01](../issues/01-macos-capture-audio.md). Gathered 2026-12-04. Current macOS SDK docs list APIs up to **macOS 27.0**.

Abbreviations: **SCK** = ScreenCaptureKit, **TCC** = macOS privacy consent database, **HAL** = Core Audio hardware abstraction layer, **DR** = code-signing designated requirement.

## TL;DR

- **Video**: use SCK (`SCShareableContent` → `SCContentFilter` → `SCStream`). It covers displays, single windows and whole apps from **macOS 12.3**, and it can exclude Rudá itself from the capture. Frames arrive as IOSurface-backed `CVPixelBuffer`s inside `CMSampleBuffer`s. Ask for `420f`/`420v` and hand the buffer straight to a VideoToolbox `VTCompressionSession` (zero copy). The same `420f` buffer can also be drawn by GPUI's `surface()` element (zero copy).
- **Per-app audio**: SCK audio (**macOS 13.0+**) is filtered *only at the application level*, and it uses the **same filter as the video**. It cannot give "share this window, but play audio from apps X and Y". Core Audio **process taps** (**macOS 14.2+**) are independent of video. They take an explicit list of processes (or "everything except" a list), and that list can be changed on a live tap. That makes them the natural fit for "toggle individual apps on and off". On **macOS 26.0+** taps can also target apps by **bundle ID** and re-attach when an app relaunches.
- **Permissions**: video and SCK audio use the **Screen & System Audio Recording** TCC grant (`NSScreenCaptureUsageDescription`). Taps use a separate **system audio recording** grant (`NSAudioCaptureUsageDescription`, 14.2+). There is no public API to check or request that grant ahead of time. On macOS 15+, apps that enumerate content themselves (not through the system picker) get a recurring **monthly** "bypass the system private window picker" re-confirmation.
- **Rust**: `objc2-screen-capture-kit`, `objc2-core-audio`, `objc2-core-media`, `objc2-core-video` and `objc2-video-toolbox` (all 0.3.2) cover every API needed, including the macOS 26 tap additions. Zed's GPUI already uses `objc2-screen-capture-kit =0.3.2`. The higher-level `screencapturekit` crate (12.0.1) is active and convenient, but it builds a Swift bridge and has its own CF type layer.

## 1. ScreenCaptureKit (video)

### Enumeration

- `SCShareableContent` exposes `displays`, `windows` and `applications`. Use `getExcludingDesktopWindows(_:onScreenWindowsOnly:…)` to filter the list. ([SCShareableContent](https://developer.apple.com/documentation/screencapturekit/scshareablecontent), macOS 12.3)
- `SCRunningApplication` has `processID`, `bundleIdentifier` and `applicationName`. `SCWindow` has `windowID`, `title`, `owningApplication`, `windowLayer`, `frame`, `isOnScreen` and `isActive` (14.0+ for `isActive`). ([SCRunningApplication](https://developer.apple.com/documentation/screencapturekit/scrunningapplication), [SCWindow](https://developer.apple.com/documentation/screencapturekit/scwindow))
- `SCShareableContent.getCurrentProcessShareableContent` (**14.4**) returns this process's own content, which helps when building the "exclude Rudá" filter. ([doc](https://developer.apple.com/documentation/screencapturekit/scshareablecontent/getcurrentprocessshareablecontent(completionhandler:)))
- `SCShareableContent.info(for: filter)` (**14.0**) returns a filter's `contentRect` and `pointPixelScale`, which helps size the output. ([doc](https://developer.apple.com/documentation/screencapturekit/scshareablecontent/info(for:)))

### Content filters ([SCContentFilter](https://developer.apple.com/documentation/screencapturekit/sccontentfilter), macOS 12.3)

| Source | Initializer | Notes |
|---|---|---|
| Single window | `init(desktopIndependentWindow:)` | Follows the window across displays ([WWDC22 10156](https://developer.apple.com/videos/play/wwdc2022/10156/)) |
| Whole display | `init(display:excludingWindows:)` / `init(display:excludingApplications:exceptingWindows:)` | Excluding apps also removes their audio |
| Whole app(s) on a display | `init(display:including:exceptingWindows:)` (a list of `SCRunningApplication`s) | Captures only those apps' windows, but within one display's bounds |
| Specific windows on a display | `init(display:including:)` (a list of windows) | |

- Each filter has three stages: display, then the apps to include or exclude, then window exceptions that flip the result of the earlier stages ([init(display:including:exceptingWindows:)](https://developer.apple.com/documentation/screencapturekit/sccontentfilter/init(display:including:exceptingwindows:))).
- `includeMenuBar` (**14.2**) and `includedApplications` (**15.2**) are documented ([SCContentFilter](https://developer.apple.com/documentation/screencapturekit/sccontentfilter)).
- **Filters can be changed on a running stream** with `SCStream.updateContentFilter` and `updateConfiguration` (12.3), without restarting it ([Capturing screen content in macOS](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos); [WWDC22 10155](https://developer.apple.com/videos/play/wwdc2022/10155/): "can be dynamically changed on the fly without recreating the stream").
- "Whole application" capture is tied to one display. An app with windows on two displays needs a choice of display, or the system picker's `singleApplication`/`multipleApplications` modes.

### Excluding Rudá itself

- The documented pattern is to build the display filter with `excludingApplications: [ourSCRunningApplication]`, matched by bundle identifier. Apple's sample does exactly this "to avoid the hall of mirrors" ([Capturing screen content in macOS](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos); WWDC22 10156). Excluding the app also removes its audio (WWDC22 10155: "If these removed apps include any audio, their audio will be removed from the audio output").
- `SCStreamConfiguration.excludesCurrentProcessAudio` (**13.0**) removes our own audio even when the app's windows are included ([doc](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/excludescurrentprocessaudio)).
- Do **not** rely on `NSWindow.sharingType = .none`. Developer reports say SCK still captures such windows on macOS 15.4+, and Apple DTS replied that there is no public API to prevent capture ([forum 792152](https://developer.apple.com/forums/thread/792152)).

### Configuration and frame delivery ([SCStreamConfiguration](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration))

| Property | Min macOS | Fact |
|---|---|---|
| `width`, `height`, `scalesToFit`, `sourceRect`, `destinationRect`, `preservesAspectRatio` | 12.3 (aspect 14.0) | The output is scaled by SCK on the GPU. WWDC22 10155 warns that "frequently changing the stream's output dimension can lead to additional memory allocation" |
| `pixelFormat` | 12.3 | Supported: `BGRA`, `l10r` (ARGB2101010), `420v`, `420f` ([doc](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/pixelformat)). WWDC22 10155: "use pixel format YUV420 for encoding and streaming", BGRA "for onscreen display" |
| `colorMatrix`, `colorSpaceName` | 12.3 | `colorMatrix` applies only to `420v`/`420f` |
| `minimumFrameInterval` | 12.3 | 0 (the default) means the maximum rate. Set 1/60 for 60 fps ([doc](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/minimumframeinterval)) |
| `queueDepth` | 12.3 | Default and minimum 3, maximum 8 ([doc](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/queuedepth)). More frames can raise fps, at the cost of more memory and "potentially a latency trade-off" (WWDC22 10155) |
| `showsCursor` | 12.3 | On by default. The cursor is **pre-rendered into the frame**, custom cursors included (WWDC22 10155) |
| `showMouseClicks` | **15.0** | |
| `captureResolution`, `shouldBeOpaque`, `ignoreShadowsDisplay/SingleWindow`, `capturesShadowsOnly`, `presenterOverlayPrivacyAlertSetting` | **14.0** | |
| `includeChildWindows` | **14.2** | |
| `captureDynamicRange`, `init(preset:)` (HDR presets), `captureMicrophone`, `microphoneCaptureDeviceID` | **15.0** | |
| `capturesAudio`, `sampleRate` (8/16/24/48 kHz, default 48 k), `channelCount` (1 or 2, default 2), `excludesCurrentProcessAudio` | **13.0** | ([sampleRate](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/samplerate), [channelCount](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/channelcount)) |

- **Delivery**: each output type (`.screen`, `.audio` 13.0, `.microphone` 15.0) is added with `addStreamOutput(_:type:sampleHandlerQueue:)` on its own dispatch queue ([SCStreamOutputType](https://developer.apple.com/documentation/screencapturekit/scstreamoutputtype)).
- Each video `CMSampleBuffer` carries `SCStreamFrameInfo` attachments: `status`, `displayTime`, `scaleFactor`, `contentScale`, `contentRect`, `dirtyRects`, … ([SCStreamFrameInfo](https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo)).
- Only `SCFrameStatus.complete` carries a new image. `idle` "means the video sample hasn't changed, so there's no new IOSurface" (WWDC22 10156). A static screen therefore costs almost nothing to capture.
- `dirtyRects` gives the changed regions ([doc](https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo/dirtyrects)). An encoder or ROI hint could use them.
- **Surface pool rule** (WWDC22 10155): the app must return surfaces within `minimumFrameInterval × (queueDepth − 1)`, or frames are delayed. At 60 fps with depth 3 that is about 33 ms per frame, which bounds how long the encoder may hold a captured buffer.
- `SCStreamDelegate` has `stream(_:didStopWithError:)`, plus `streamDidBecomeActive`/`Inactive` (15.2 per the `screencapturekit` crate's feature table) ([SCStreamDelegate](https://developer.apple.com/documentation/screencapturekit/scstreamdelegate)).

### System picker ([SCContentSharingPicker](https://developer.apple.com/documentation/screencapturekit/sccontentsharingpicker), macOS 14.0)

- This is the OS-provided selection UI. Its modes are `singleWindow`, `multipleWindows`, `singleApplication`, `multipleApplications` and `singleDisplay` ([SCContentSharingPickerMode](https://developer.apple.com/documentation/screencapturekit/sccontentsharingpickermode)). The app receives an `SCContentFilter` through an observer (WWDC23 10136).
- Apple's framework overview calls the picker "the recommended approach" ([ScreenCaptureKit](https://developer.apple.com/documentation/screencapturekit)).
- `isAvailable` was added in **27.0** ([doc](https://developer.apple.com/documentation/screencapturekit/sccontentsharingpicker/isavailable)).
- Every live `SCStream` shows up in the system **Video menu bar item**, with a preview and controls (WWDC23 10136).

### Other APIs (not needed for live sharing)

- `SCScreenshotManager` (14.0); `SCScreenshotConfiguration` (26.0).
- `SCRecordingOutput` (15.0).
- `SCClipBufferingOutput` and `SCRecordingEditor` (27.0).

## 2. Audio: SCK audio vs Core Audio process taps

### SCK audio (macOS 13.0+)

- Audio is captured as part of the same `SCStream` and controlled by the same `SCContentFilter`. "Audio capture can only be filtered at an application level" (WWDC22 10156). WWDC22 10155 spells out what that means for each filter type:
  - **Single-window filter**: "all the audio content from the application that contains the window will be captured, even from those windows that are not present in the video output."
  - **Display + included apps**: audio from exactly those apps.
  - **Display + excluded apps**: every app's audio except the excluded ones. Window exceptions do *not* bring audio back. In WWDC22 10155's example, a Safari window kept in the video still had all Safari audio removed.
- **What this means for Rudá**: the audio app set is tied to the video filter. "Share window W" gives audio from W's app only. "Share display, but mute app X" also removes X's windows from the picture. To decouple them, one option is a second SCK stream used only for audio, with its own app-list filter. Its video output is still produced and would need to be made tiny or slow; this trick is **not documented by Apple** and is unverified here. Taps avoid the problem entirely.
- Format: CMSampleBuffers of PCM, sample rate and channel count as configured (≤48 kHz, ≤2 ch).
- Microphone capture through SCK (15.0) is out of scope (map: no microphone).

### Core Audio process taps (macOS 14.2+)

Primary sources: [Capturing system audio with Core Audio taps](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps) and the SDK headers `AudioHardware.h` and `CATapDescription.h`.

- **Flow**:
  1. Build a `CATapDescription`.
  2. Call `AudioHardwareCreateProcessTap(desc, &tapID)` (**14.2**, `API_AVAILABLE(macos(14.2))` in the header).
  3. Read `kAudioTapPropertyUID`.
  4. Create a private aggregate device (`AudioHardwareCreateAggregateDevice`) whose `kAudioAggregateDeviceTapListKey` ("taps") contains the tap UID.
  5. Add an IOProc and call `AudioDeviceStart`.
  6. Tear down with `AudioHardwareDestroyAggregateDevice` and `AudioHardwareDestroyProcessTap`.
- **Choosing processes**:
  - `kAudioHardwarePropertyProcessObjectList` lists audio-client process objects.
  - `kAudioHardwarePropertyTranslatePIDToProcessObject` maps a PID to its object, and returns `kAudioObjectUnknown` for a process that isn't an audio client.
  - Each process object exposes `kAudioProcessPropertyBundleID` and `kAudioProcessPropertyIsRunningOutput`, which reports whether it is actively playing. Together these let the UI show "apps currently making sound" ([AudioHardware.h], SDK 15.4).
- **Description options** ([CATapDescription](https://developer.apple.com/documentation/coreaudio/catapdescription)):
  - `init(stereoMixdownOfProcesses:)` / `init(monoMixdownOfProcesses:)`: include-list.
  - `init(stereoGlobalTapButExcludeProcesses:)`: everything except a list.
  - `processes`, `isExclusive` ("tap all processes except the process listed"), `isMixdown`/`isMono`.
  - `isPrivate`: tap visible only to the creating process.
  - `muteBehavior`: `unmuted` (default), `muted`, `mutedWhenTapped`.
  - `deviceUID`/`stream`.
  - **26.0+**: `bundleIDs` ("bundle ID of a process to tap or exclude") and `isProcessRestoreEnabled` ("save tapped processes by bundle ID when they exit, and restore them to the tap when they start up again") ([bundleIDs](https://developer.apple.com/documentation/coreaudio/catapdescription/bundleids), [isProcessRestoreEnabled](https://developer.apple.com/documentation/coreaudio/catapdescription/isprocessrestoreenabled)).
- **Live toggling**: per the header, `kAudioTapPropertyDescription` "can be used to modify and set the description of an existing tap". The app list can therefore change without rebuilding the aggregate device. Two ways to model per-app on/off:
  - **(a) One mixdown tap**: one tap whose `processes` list is edited live. Gives one mixed stream to encode.
  - **(b) One tap per app**: several taps on one aggregate device, giving separate channels/streams per app and local mixing (more work, finer control).
- **Ready signal**: `kAudioAggregateDeviceTapAutoStartKey` makes `AudioDeviceStart` wait until a tapped process first produces audio.
- **Excluding Rudá**: use the global "exclude" form with Rudá's own process object, or simply leave Rudá out of an include-list.

### Comparison

| | SCK audio | Core Audio tap |
|---|---|---|
| Min macOS | 13.0 | 14.2 (bundle-ID targeting and relaunch restore: 26.0) |
| Granularity | Application, tied to the video filter | Process list (or bundle IDs on 26+), independent of video |
| Change at runtime | `updateContentFilter`, which changes the video too | Set `kAudioTapPropertyDescription` |
| Permission | Screen & System Audio Recording (same as video) | System audio recording (`NSAudioCaptureUsageDescription`) |
| Permission check | Same as screen recording | **No public API** to query or request; a denied tap delivers silence (see §3) |
| Output | `CMSampleBuffer` PCM ≤48 kHz/2 ch, same stream as video | HAL IOProc buffers in the tap's format (`kAudioTapPropertyFormat`) |
| Mute source locally | No | Optional (`muteBehavior`) |

## 3. TCC permissions and signing

- **Screen recording (video and SCK audio)**:
  - `NSScreenCaptureUsageDescription` is required in Info.plist ([ScreenCaptureKit overview](https://developer.apple.com/documentation/screencapturekit)).
  - The consent is stored in the Screen Recording privacy setting (WWDC22 10156).
  - Apple's sample notes that "After you grant permission, you need to restart the app to enable capture" ([Capturing screen content in macOS](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos)).
  - No entitlement grants SCK access; it is purely TCC (summary in the [`screencapturekit` crate README](https://github.com/doom-fish/screencapturekit-rs), consistent with Apple's entitlement list).
- **macOS 15+ periodic re-confirmation**: apps that enumerate content and capture directly get an alert saying the app "is requesting to bypass the system private window picker", with an "Allow for one month" option.
  - Apple DTS named two ways to avoid it: present `SCContentSharingPicker`, or the **Persistent Content Capture** entitlement (`com.apple.developer.persistent-content-capture`, macOS 14.4+), which "is specifically intended for screen sharing products" ([forum 765103](https://developer.apple.com/forums/thread/765103)).
  - That entitlement must be requested from Apple via a form ([doc](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.persistent-content-capture)). It is a managed capability, so it needs an Apple-issued provisioning profile, which a self-signed build does not have. *That conclusion is inferred and not verified.*
  - The monthly cadence (changed from weekly during the 15.0 beta) is reported by press, not in Apple docs.
- **System audio recording (taps)**:
  - `NSAudioCaptureUsageDescription` (14.2+) is required ([doc](https://developer.apple.com/documentation/bundleresources/information-property-list/nsaudiocaptureusagedescription)).
  - "The first time you start recording from an aggregate device that contains a tap, the system prompts" ([Apple sample](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps)).
  - There is no public API to preflight or query the grant. Community reports say a denied tap returns **silence** ([forum 771864](https://developer.apple.com/forums/thread/771864), Apple reply Jan 2025).
- **Self-signed identity matters**: TCC remembers a grant against the app's designated requirement. "Ad hoc signed code … has a DR but it's tied to that specific version of the code", so every update would prompt again ([TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements)). The map's "stable self-signed identity" is what keeps Screen Recording and audio grants across auto-updates. Prototype this on both permissions.

## 4. Zero-copy path into a hardware encoder

1. SCK `.screen` output → `CMSampleBufferGetImageBuffer` → a `CVPixelBuffer` "backed by an IOSurface" ([Capturing screen content in macOS](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos); WWDC22 10156: "the CMSampleBuffer is IOSurface backed").
2. Set `pixelFormat` to `420v` or `420f` so SCK's GPU scaler outputs NV12 directly, the format the hardware H.264/HEVC encoders take natively. If the source format doesn't match what the encoder wants, "VideoToolbox converts each [buffer] internally" ([VTCompressionSessionGetPixelBufferPool](https://developer.apple.com/documentation/videotoolbox/vtcompressionsessiongetpixelbufferpool(_:))), which is an extra GPU pass.
3. Pass the `CVPixelBuffer` to `VTCompressionSessionEncodeFrame`. "The session and/or encoder retains the image buffer as long as necessary" ([doc](https://developer.apple.com/documentation/videotoolbox/vtcompressionsessionencodeframe(_:imagebuffer:presentationtimestamp:duration:frameproperties:sourceframerefcon:infoflagsout:))). That retention holds an SCK pool surface, so encode time must fit the pool rule in §1; raising `queueDepth` gives slack.
4. Low-latency encoder settings (VideoToolbox; codec choice belongs to another ticket):
   - `kVTVideoEncoderSpecification_EnableLowLatencyRateControl` (**11.3**): infinite GOP, no B-frames or lookahead, High profiles only, temporal layers ([doc](https://developer.apple.com/documentation/videotoolbox/kvtvideoencoderspecification_enablelowlatencyratecontrol)).
   - `kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder` (10.9).
   - `kVTCompressionPropertyKey_RealTime` (10.9).
   - `kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality` (11.0).
   - `kVTCompressionPropertyKey_MaximizePowerEfficiency` (10.14).
5. **Local preview in GPUI**: GPUI's `surface()` element takes a `CFRetained<CVPixelBuffer>` and renders it through a `CVMetalTextureCache` with no copy. Its Metal renderer currently **only accepts `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` (`420f`)**: `ensure!(pixel_format == …420…FullRange, "unsupported surface pixel format")` (zed `crates/gpui/src/elements/surface.rs`, `crates/gpui_apple/src/metal_renderer.rs`, main as of 2026-12). Capturing as `420f` therefore feeds the encoder and the self-preview from one buffer. Viewers decoding into `420f` can use the same element.

## 5. Rust bindings (versions from crates.io, 2026-12-04)

| Crate | Version / updated | Covers | Notes |
|---|---|---|---|
| [`objc2-screen-capture-kit`](https://docs.rs/objc2-screen-capture-kit) | 0.3.2 / 2025-10-04 | All of SCK incl. picker, filters, config | Auto-generated from SDK headers; raw and mostly `unsafe`. **Zed's GPUI pins `=0.3.2`** and uses it for display capture (`crates/gpui_macos/src/screen_capture.rs`: `initWithDisplay_excludingWindows`, BGRA, `scalesToFit`). |
| [`objc2-core-audio`](https://docs.rs/objc2-core-audio) | 0.3.2 | `AudioHardwareCreateProcessTap`, `AudioHardwareCreateAggregateDevice`, `CATapDescription` incl. 26.0 `setBundleIDs`/`setProcessRestoreEnabled` | Features `AudioHardware` + `objc2` |
| `objc2-core-media` / `objc2-core-video` / `objc2-io-surface` / `objc2-video-toolbox` | 0.3.2 | CMSampleBuffer, CVPixelBuffer, IOSurface, VTCompressionSession | GPUI already depends on core-media/core-video `=0.3.2` |
| `objc2` | 0.6.5 / 2026-10-05 | Runtime, `define_class!` for delegate/output objects | |
| [`screencapturekit`](https://github.com/doom-fish/screencapturekit-rs) | 12.0.1 / 2026-12-02 | Safe SCK wrapper: async (executor-agnostic), picker, IOSurface/Metal helpers, `macos_13_0`…`macos_26_0` feature gates | Builds a **Swift bridge** (`swift-bridge/`, needs the Swift toolchain at build time; deployment target ≥12.3 or the Swift runtime fails to load). Uses its own `apple-cf` types, not `objc2`, so handing buffers to GPUI/objc2 VideoToolbox needs raw-pointer bridging. 12 major versions so far means API churn. No Core Audio taps, no VideoToolbox. |
| [`cidre`](https://github.com/yury/cidre) | 0.30.1 / 2026-11-13 | SCK (`cidre::sc`), Core Audio taps (`core_audio::TapDesc`), VideoToolbox, CoreMedia in one crate | Opinionated "Rusty" API, macOS 12+ minimum; separate type universe from objc2 |
| `scap` | 0.0.8 / 2025-08 | Cross-platform capture wrapper | Low activity; hides SCK details Rudá needs |

**What this suggests (options, not decisions)**:
- **objc2 family**: one consistent type system with GPUI (`CFRetained<CVPixelBuffer>` passes straight to `surface()`) and full API coverage. The cost is writing thin safe wrappers ourselves (`define_class!` for `SCStreamOutput`, block handling).
- **`screencapturekit`**: quicker SCK ergonomics, but adds a Swift build step and a type bridge, and audio still needs `objc2-core-audio` for taps.
- **`cidre`**: one crate for SCK, taps and VT, but a type world parallel to GPUI's objc2.

## 6. Minimum macOS per feature

| Feature | Min macOS |
|---|---|
| VT low-latency rate control | 11.3 |
| SCK display / window / app video, cursor on/off, exclude own app (video), `updateContentFilter` | 12.3 |
| SCK audio, `excludesCurrentProcessAudio` | 13.0 |
| System picker, `captureResolution`, shadow controls, `info(for:)`, screenshots | 14.0 |
| **Core Audio process taps**, `NSAudioCaptureUsageDescription`, `includeMenuBar`, `includeChildWindows` | **14.2** |
| `getCurrentProcessShareableContent`, Persistent Content Capture entitlement | 14.4 |
| `showMouseClicks`, HDR capture, SCK microphone, recording output; monthly "bypass picker" alert begins | 15.0 |
| `SCContentFilter.includedApplications` | 15.2 |
| Taps by `bundleIDs` + `isProcessRestoreEnabled` | 26.0 |
| `SCContentSharingPicker.isAvailable`, clip buffering | 27.0 |

## 7. Open risks

- **Multi-process apps and taps**: browsers and Electron apps often play audio from helper processes, whose PIDs and bundle IDs differ from the main app. Mapping "app X" to the right process objects (or helper bundle IDs on 26+) needs a prototype. SCK's app-level filter may handle this for us; that is unverified.
- **Silent-tap failure modes**: a denied tap returns silence with no error ([forum 771864](https://developer.apple.com/forums/thread/771864)). A May 2026 report on 26.5 beta describes a tap that switches to all-zero buffers after minutes while audio is still audible, recovered only by rebuilding the tap and aggregate device ([forum 825780](https://developer.apple.com/forums/thread/825780), no Apple reply).
- **Monthly re-consent**: on 15+, Rudá's own source picker triggers the "bypass private window picker" alert every month. Avoiding it means using `SCContentSharingPicker` (system UI, 14.0+), which limits how much of the Source UI Rudá controls. The Persistent Content Capture entitlement is probably out of reach without a paid Apple account (inferred).
- **TCC and self-signed updates**: grants must survive auto-update. This depends on a stable DR, so verify it with a real update cycle.
- **SCK audio/video coupling**: if SCK audio is used instead of taps, per-app toggles change the video filter too.
- **Window capture edge cases** (minimised, full-screen Spaces, window closed mid-Share): `stream(_:didStopWithError:)` and frame `status` cover some of this. Belongs to the "Failure and reconnect behaviour" gap.
- **Self-preview format**: GPUI's surface renderer accepts only `420f`. A different capture format (e.g. `l10r` for HDR) needs a GPUI change or a conversion pass.

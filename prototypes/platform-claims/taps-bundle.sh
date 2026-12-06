#!/bin/sh
# PROTOTYPE — wraps the taps bin in a bundle with NSAudioCaptureUsageDescription (audio-tap TCC).
set -e
cargo build --release --bin taps
A=TapProbe.app; mkdir -p $A/Contents/MacOS
cp target/release/taps $A/Contents/MacOS/TapProbe
cat > $A/Contents/Info.plist <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.ruda.prototype.tapprobe</string>
<key>CFBundleName</key><string>TapProbe</string>
<key>CFBundleExecutable</key><string>TapProbe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSBackgroundOnly</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>Prototype: measure per-app audio taps.</string>
</dict></plist>
P
codesign -s - --force $A

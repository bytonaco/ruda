#!/bin/sh
# PROTOTYPE — build + Velopack-pack RudaTccProbe at version $1, signed with the throwaway
# self-signed identity "Ruda Proto Signing" (keychain $KC, added to the search list only while packing).
# Usage: KC=/path/proto.keychain-db ./tcc-release.sh 1.0.0
set -e
V=$1; export PATH="$PATH:/usr/local/share/dotnet:$HOME/.dotnet/tools" DOTNET_ROLL_FORWARD=Major
PROBE_BUILD=$V cargo build --release --bin tccapp
B=build-$V; rm -rf $B; mkdir -p $B/RudaTccProbe.app/Contents/MacOS $B/RudaTccProbe.app/Contents/Resources
cp target/release/tccapp $B/RudaTccProbe.app/Contents/MacOS/RudaTccProbe
cat > $B/Info.plist <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.ruda.prototype.tccprobe</string>
<key>CFBundleName</key><string>RudaTccProbe</string>
<key>CFBundleExecutable</key><string>RudaTccProbe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$V</string>
<key>CFBundleShortVersionString</key><string>$V</string>
<key>LSUIElement</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>Prototype: check the audio-tap grant survives updates.</string>
</dict></plist>
P
cp $B/Info.plist $B/RudaTccProbe.app/Contents/Info.plist
OLD=$(security list-keychains -d user | tr -d '"' | xargs)
security unlock-keychain -p proto "$KC"
security list-keychains -d user -s $OLD "$KC"
trap 'security list-keychains -d user -s $OLD' EXIT
vpk pack -u RudaTccProbe -v $V -p $B/RudaTccProbe.app -e RudaTccProbe \
  --plist $B/Info.plist --signAppIdentity "Ruda Proto Signing" -o releases

#!/bin/sh
# PROTOTYPE — LPROJ=1 adds en/es/pt-BR .lproj/InfoPlist.strings (variant B). Wraps the locale bin in a bundle that declares CFBundleLocalizations only.
set -e
cargo build --release --bin locale
A=LocaleProbe.app; rm -rf $A; mkdir -p $A/Contents/MacOS
cp target/release/locale $A/Contents/MacOS/LocaleProbe
cat > $A/Contents/Info.plist <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.ruda.prototype.localeprobe</string>
<key>CFBundleName</key><string>LocaleProbe</string>
<key>CFBundleExecutable</key><string>LocaleProbe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.0.1</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleLocalizations</key><array><string>en</string><string>es</string><string>pt-BR</string></array>
<key>LSMinimumSystemVersion</key><string>14.2</string>
</dict></plist>
P
if [ "$LPROJ" = 1 ]; then
  for l in en:LocaleProbe es:SondaIdioma pt-BR:SondaIdioma; do
    d=$A/Contents/Resources/${l%%:*}.lproj; mkdir -p $d
    printf '"CFBundleName" = "%s";\n' "${l#*:}" > $d/InfoPlist.strings
  done
fi
codesign -s - --force $A
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f $A

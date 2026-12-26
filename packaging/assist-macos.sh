#!/usr/bin/env bash
# Build and notarize a Developer ID disk image on a trusted Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
case "$(uname -sm)" in
    "Darwin arm64") target=aarch64-apple-darwin ;;
    "Darwin x86_64") target=x86_64-apple-darwin ;;
    *) echo "Run on a native Apple Silicon or Intel Mac." >&2; exit 1 ;;
esac
: "${MAGE_MAC_IDENTITY:?Set the Developer ID Application signing identity.}"
: "${MAGE_NOTARY_PROFILE:?Set the notarytool keychain profile name.}"
[[ $MAGE_MAC_IDENTITY == "Developer ID Application: "* ]] || {
    echo "A Developer ID Application certificate is required." >&2
    exit 1
}

work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
export MACOSX_DEPLOYMENT_TARGET=14.0
python3 packaging/assist_native.py "$work" "$target"
version=$(cat "$work/version")
app="$work/payload/MAGE Assist.app"
resources="$app/Contents/Resources"
templates=packaging/assist-macos
sed "s/@VERSION@/$version/g" "$templates/Info.plist" > "$app/Contents/Info.plist"
cp "$templates/PrivacyInfo.xcprivacy" "$resources/"
plutil -lint "$app/Contents/Info.plist" "$resources/PrivacyInfo.xcprivacy" "$templates/Assist.entitlements"
icons="$work/mage.iconset"
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/icon-512.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    if (( double <= 512 )); then
        sips -z "$double" "$double" assets/icon-512.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
    fi
done
iconutil -c icns "$icons" -o "$resources/mage.icns"

codesign --force --timestamp --options runtime --entitlements "$templates/Assist.entitlements" \
    --sign "$MAGE_MAC_IDENTITY" "$app"
codesign --verify --deep --strict --verbose=2 "$app"
ln -s /Applications "$work/payload/Applications"
name="mage-assist-$version-$target.dmg"
image="$work/$name"
hdiutil create -volname "MAGE Assist" -srcfolder "$work/payload" -format UDZO "$image"
codesign --timestamp --sign "$MAGE_MAC_IDENTITY" "$image"
xcrun notarytool submit "$image" --keychain-profile "$MAGE_NOTARY_PROFILE" --wait
xcrun stapler staple "$image"
xcrun stapler validate "$image"
codesign --verify --strict --verbose=2 "$image"
spctl --assess --type open --context context:primary-signature --verbose=2 "$image"

mkdir -p dist
mkdir dist/assist-native
cp "$image" "$resources/THIRD-PARTY-NOTICES" "$resources/sbom.cdx.json" dist/assist-native/
(cd dist/assist-native && shasum -a 256 "$name" > "$name.sha256")

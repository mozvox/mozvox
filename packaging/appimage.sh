#!/bin/sh
# Builds dist/mozvox-linux-amd64.AppImage from target/release/mozvox.
# Needs appimagetool in PATH (or APPIMAGETOOL=/path/to/it).
set -eu
cd "$(dirname "$0")/.."
tool=${APPIMAGETOOL:-appimagetool}
app=target/AppDir

rm -rf "$app"
mkdir -p "$app/usr/bin" "$app/usr/share/applications" "$app/usr/share/icons/hicolor/256x256/apps" dist
cp target/release/mozvox "$app/usr/bin/"
cp packaging/mozvox.desktop "$app/"
cp packaging/mozvox.desktop "$app/usr/share/applications/"
cp assets/mozvox-256.png "$app/mozvox.png"
cp assets/mozvox-256.png "$app/usr/share/icons/hicolor/256x256/apps/mozvox.png"
cat > "$app/AppRun" <<'RUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/mozvox" "$@"
RUN
chmod +x "$app/AppRun"

ARCH=x86_64 "$tool" --appimage-extract-and-run "$app" "dist/mozvox-linux-amd64.AppImage" 2>&1 \
  || ARCH=x86_64 "$tool" "$app" "dist/mozvox-linux-amd64.AppImage"

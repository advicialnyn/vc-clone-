#!/bin/sh
# ffmpeg and ffprobe for the Mac App Store build: LGPL only, arm64, macOS 14, every library linked in statically.
# Writes dist/mas-tools/{ffmpeg,ffprobe} and adds the sources to dist/mas-tools/SOURCES.txt.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK=${MAS_WORK:-$ROOT/dist/mas-src}
OUT=$ROOT/dist/mas-tools
PREFIX=$WORK/prefix
JOBS=$(sysctl -n hw.ncpu)

export MACOSX_DEPLOYMENT_TARGET=14.0
export CFLAGS="-arch arm64 -mmacosx-version-min=14.0 -O2"
export CXXFLAGS="$CFLAGS"
export LDFLAGS="-arch arm64 -mmacosx-version-min=14.0"
# Only our own libraries: Homebrew's must not end up inside.
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
unset PKG_CONFIG_PATH

# name|address|SHA-256|licence
SOURCES='
ffmpeg-9.1|https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz|1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433|LGPL-2.1-or-later
lame-3.100|https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz|ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e|LGPL-2.0-or-later
opus-1.5.2|https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz|65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1|BSD-3-Clause
libogg-1.3.6|https://downloads.xiph.org/releases/ogg/libogg-1.3.6.tar.xz|5c8253428e181840cd20d41f3ca16557a9cc04bad4a3d04cce84808677fa1061|BSD-3-Clause
libvorbis-1.3.7|https://downloads.xiph.org/releases/vorbis/libvorbis-1.3.7.tar.xz|b33cc4934322bcbf6efcbacf49e3ca01aadbea4114ec9589d1b1e9d20f72954b|BSD-3-Clause
freetype-2.14.1|https://download.savannah.gnu.org/releases/freetype/freetype-2.14.1.tar.xz|32427e8c471ac095853212a37aef816c60b42052d4d9e48230bab3bdf2936ccc|FTL
fribidi-1.0.16|https://github.com/fribidi/fribidi/releases/download/v1.0.16/fribidi-1.0.16.tar.xz|1b1cde5b235d40479e91be2f0e88a309e3214c8ab470ec8a2744d82a5a9ea05c|LGPL-2.1-or-later
harfbuzz-12.2.0|https://github.com/harfbuzz/harfbuzz/releases/download/12.2.0/harfbuzz-12.2.0.tar.xz|ecb603aa426a8b24665718667bda64a84c1504db7454ee4cadbd362eea64e545|MIT
libass-0.17.4|https://github.com/libass/libass/releases/download/0.17.4/libass-0.17.4.tar.xz|78f1179b838d025e9c26e8fef33f8092f65611444ffa1bfc0cfac6a33511a05a|ISC
libvpx-1.17.0|https://github.com/webmproject/libvpx/archive/refs/tags/v1.17.0.tar.gz|1020f184046187baa2985dbde38e0691f49c44088bca7a1842b0236c6081dc0a|BSD-3-Clause
'

# What the engine asks of ffmpeg; rubberband and libx264 are left out on purpose (GPL), the engine has fallbacks.
ENCODERS="aac alac flac libmp3lame libopus libvorbis libvpx libvpx-vp9 pcm_s16le pcm_s16be pcm_s24le h264_videotoolbox mpeg4 mjpeg png"
FILTERS="aformat apad aresample asetpts ass atempo atrim color concat format fps gblur loop overlay pan scale setsar split subtitles volume"
MUXERS="mp4 mov ipod matroska webm mp3 ogg opus flac wav adts f32le null image2 yuv4mpegpipe srt webvtt ass"

source_line() {
    echo "$SOURCES" | grep "^$1|"
}

# Downloads (once), checks the SHA-256 and unpacks a clean copy; prints the folder.
unpack() {
    line=$(source_line "$1")
    url=$(echo "$line" | cut -d'|' -f2)
    sum=$(echo "$line" | cut -d'|' -f3)
    file="$WORK/downloads/$(basename "$url")"
    mkdir -p "$WORK/downloads" "$WORK/build"
    [ -f "$file" ] || curl -sfL --max-time 600 -o "$file" "$url"
    got=$(shasum -a 256 "$file" | cut -d' ' -f1)
    if [ "$got" != "$sum" ]; then
        echo "build-ffmpeg-lgpl: $file has SHA-256 $got, not $sum" >&2
        exit 1
    fi
    rm -rf "$WORK/build/$1"
    mkdir -p "$WORK/build/$1"
    tar -xf "$file" -C "$WORK/build/$1" --strip-components 1
    echo "$WORK/build/$1"
}

autotools() {
    dir=$(unpack "$1")
    shift
    # libvorbis 1.3.7 passes a flag today's Apple linker refuses.
    sed -i '' 's/-force_cpusubtype_ALL//g' "$dir/configure"
    (cd "$dir" && ./configure --prefix="$PREFIX" --host=aarch64-apple-darwin --disable-shared --enable-static "$@" >/dev/null &&
        make -j"$JOBS" >/dev/null && make install >/dev/null)
}

mesonlib() {
    dir=$(unpack "$1")
    shift
    (cd "$dir" && meson setup build --prefix="$PREFIX" --libdir=lib --buildtype=release --default-library=static "$@" >/dev/null &&
        ninja -C build >/dev/null && ninja -C build install >/dev/null)
}

rm -rf "$PREFIX"
mkdir -p "$PREFIX" "$OUT"

autotools lame-3.100 --disable-frontend --disable-gtktest
autotools opus-1.5.2 --disable-doc --disable-extra-programs
autotools libogg-1.3.6
autotools libvorbis-1.3.7 --disable-oggtest --disable-docs --disable-examples
autotools freetype-2.14.1 --without-harfbuzz --without-png --without-zlib --without-bzip2 --without-brotli
mesonlib fribidi-1.0.16 -Ddocs=false -Dtests=false -Dbin=false
mesonlib harfbuzz-12.2.0 -Dfreetype=enabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled \
    -Dchafa=disabled -Dtests=disabled -Ddocs=disabled -Dutilities=disabled
autotools libass-0.17.4 --disable-fontconfig --enable-coretext --disable-require-system-font-provider --disable-libunibreak
# libvpx has its own configure (darwin23 is macOS 14) and keeps its configure line in the library: neutral prefix.
dir=$(unpack libvpx-1.17.0)
rm -rf "$WORK/vpx"
(cd "$dir" && CFLAGS="$CFLAGS -ffile-prefix-map=$dir=." ./configure --prefix=/vpx --target=arm64-darwin23-gcc \
    --disable-shared --enable-static --disable-examples --disable-tools --disable-docs --disable-unit-tests \
    --enable-vp8 --enable-vp9 >/dev/null && make -j"$JOBS" >/dev/null && make install DESTDIR="$WORK/vpx" >/dev/null)
cp -R "$WORK/vpx/vpx/" "$PREFIX/"
sed -i '' "s|^prefix=.*|prefix=$PREFIX|" "$PREFIX/lib/pkgconfig/vpx.pc"

dir=$(unpack ffmpeg-9.1)
# ffmpeg -L prints the configure line: the libraries come through CPATH/LIBRARY_PATH and the prefix is neutral, so
# no path of this Mac is in it.
rm -rf "$WORK/ffmpeg"
(cd "$dir" && CPATH="$PREFIX/include" LIBRARY_PATH="$PREFIX/lib" ./configure --prefix=/ffmpeg --arch=arm64 \
    --target-os=darwin --cc=clang --extra-cflags="$CFLAGS" --extra-ldflags="$LDFLAGS" --pkg-config-flags=--static \
    --enable-static --disable-shared --disable-doc --disable-ffplay --disable-network --disable-autodetect \
    --enable-videotoolbox --enable-audiotoolbox --enable-zlib --enable-bzlib --enable-iconv \
    --enable-libmp3lame --enable-libopus --enable-libvorbis --enable-libass --enable-libfreetype \
    --enable-libharfbuzz --enable-libfribidi --enable-libvpx >/dev/null &&
    CPATH="$PREFIX/include" LIBRARY_PATH="$PREFIX/lib" make -j"$JOBS" >/dev/null &&
    make install DESTDIR="$WORK/ffmpeg" >/dev/null)

for tool in ffmpeg ffprobe; do
    cp "$WORK/ffmpeg/ffmpeg/bin/$tool" "$OUT/$tool"
    strip -x "$OUT/$tool"
done

# The checks: LGPL, nothing from Homebrew or the build folder linked, every name the engine uses is there.
fail=0
"$OUT/ffmpeg" -hide_banner -L | grep -q "GNU Lesser General Public" || { echo "build-ffmpeg-lgpl: not LGPL" >&2; fail=1; }
if otool -L "$OUT/ffmpeg" "$OUT/ffprobe" | grep -v ':$' | grep -v -e '/usr/lib/' -e '/System/Library/'; then
    echo "build-ffmpeg-lgpl: a library from outside the system is linked" >&2
    fail=1
fi
check() {
    list=$("$OUT/ffmpeg" -hide_banner "-$1" 2>/dev/null)
    for name in $2; do
        echo "$list" | grep -qE "^ *[A-Za-z.|]+ +$name( |$)" || { echo "build-ffmpeg-lgpl: no $1 $name" >&2; fail=1; }
    done
}
check encoders "$ENCODERS"
check filters "$FILTERS"
check muxers "$MUXERS"
[ "$fail" = 0 ] || exit 1

{
    echo "# Sources of dist/mas-tools: name, address, SHA-256, licence"
    echo "$SOURCES" | grep -v '^$'
} >"$OUT/SOURCES.ffmpeg.txt"
echo "build-ffmpeg-lgpl: $OUT/ffmpeg and $OUT/ffprobe"

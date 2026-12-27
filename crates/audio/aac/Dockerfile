# Builds dimenshare-aac.dll: FFmpeg's AAC decoder, and nothing else of FFmpeg.
#
# Run it with build.ps1. It needs nothing on the PC but Docker.

FROM debian:bookworm-slim AS source
RUN apt-get update && apt-get install -y --no-install-recommends \
        binutils-mingw-w64-x86-64 ca-certificates curl gcc gcc-mingw-w64-x86-64-win32 \
        gnupg libc6-dev make nasm xz-utils \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home builder \
    && install -d -o builder /build
# Nothing that comes from outside needs to run as root.
USER builder
WORKDIR /build
ARG FFMPEG=9.1
# FFmpeg's release key, from https://ffmpeg.org/download.html.
ARG SIGNER=FCF986EA15E6E293A5644F10B4322F04D67658D8
RUN curl -sSf --proto '=https' --retry 3 --remote-name-all \
        "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz" \
        "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz.asc" \
        https://ffmpeg.org/ffmpeg-devel.asc \
    && gpg --batch --quiet --import ffmpeg-devel.asc \
    && gpg --batch --status-fd 1 --verify "ffmpeg-$FFMPEG.tar.xz.asc" "ffmpeg-$FFMPEG.tar.xz" \
        | grep -q "VALIDSIG $SIGNER" \
    && sha256sum "ffmpeg-$FFMPEG.tar.xz" \
    && mkdir ffmpeg && tar -xf "ffmpeg-$FFMPEG.tar.xz" -C ffmpeg --strip-components=1

FROM source AS build
# Without autodetection, the result does not depend on what else is installed. Everything
# that is left is under the LGPL.
WORKDIR /build/ffmpeg
RUN ./configure \
        --arch=x86_64 --target-os=mingw32 --enable-cross-compile \
        --cross-prefix=x86_64-w64-mingw32- \
        --disable-everything --disable-autodetect --disable-programs --disable-doc \
        --disable-avdevice --disable-avfilter --disable-avformat --disable-swresample \
        --disable-swscale --disable-network --disable-debug --disable-pthreads --enable-w32threads \
        --enable-decoder=aac \
        --extra-cflags='-fstack-protector-strong -ffile-prefix-map=/build=.' \
        --extra-ldflags=-fstack-protector-strong \
    && make -j"$(nproc)" libavcodec/libavcodec.a libavutil/libavutil.a
WORKDIR /build
COPY dimenshare-aac.c .
RUN x86_64-w64-mingw32-gcc -shared -static -s -O2 -Wall -Wextra -Werror \
        -fstack-protector-strong -ffile-prefix-map=/build=. -Iffmpeg \
        -Wl,--dynamicbase,--nxcompat,--high-entropy-va,--no-insert-timestamp \
        -o dimenshare-aac.dll dimenshare-aac.c \
        ffmpeg/libavcodec/libavcodec.a ffmpeg/libavutil/libavutil.a -lbcrypt \
    && x86_64-w64-mingw32-objdump -p dimenshare-aac.dll | grep -E 'DLL Name|dimenshare_'

# Only carries the files out. Nothing ever runs in it.
FROM scratch AS library
USER 65534
HEALTHCHECK NONE
COPY --from=build /build/dimenshare-aac.dll /
COPY --from=source /build/ffmpeg/COPYING.LGPLv2.1 /ffmpeg-license.txt

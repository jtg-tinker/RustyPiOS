FROM debian:trixie

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git pkg-config \
        libudev-dev libinput-dev libgbm-dev libdrm-dev libseat-dev \
        libxkbcommon-dev libwayland-dev libegl1-mesa-dev libgles2-mesa-dev \
        libpixman-1-dev libsystemd-dev libdbus-1-dev \
        libfontconfig-dev libfreetype-dev \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none

WORKDIR /src
COPY rust-toolchain.toml .
RUN rustup show active-toolchain || rustup toolchain install

ENV CARGO_TARGET_DIR=/target

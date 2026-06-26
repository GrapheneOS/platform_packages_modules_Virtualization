# The Dockerfile should be synced with `install_prerequisites` in `build.sh` and `build_custom_kernel.sh`
# Use Ubuntu 22.04 as the base image
FROM ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
    software-properties-common \
    ca-certificates \
    curl \
    gnupg

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
    # Base packages
    apt-utils \
    automake \
    binfmt-support \
    build-essential \
    cmake \
    debsums \
    dosfstools \
    fdisk \
    git \
    libjson-c-dev \
    libtool \
    libwebsockets-dev \
    libgbm-dev \
    libdrm-dev \
    make \
    protobuf-compiler \
    python3 \
    python3-libcloud \
    python3-marshmallow \
    python3-pytest \
    python3-yaml \
    qemu-user-static \
    qemu-utils \
    sudo \
    udev \
    wget \
    jq \
    eatmydata \
    pigz \
    aria2 \
    moreutils \
    # AArch64 specific packages
    gcc-aarch64-linux-gnu \
    libc6-dev-arm64-cross \
    qemu-system-arm \
    # x86_64 specific packages
    qemu-system

# Configure multi-arch sources to use ports.ubuntu.com for arm64
RUN sed -i 's/^deb /deb [arch=amd64] /' /etc/apt/sources.list && \
    cp /etc/apt/sources.list /etc/apt/sources.list.d/arm64.list && \
    sed -i 's/\[arch=amd64\]/[arch=arm64]/' /etc/apt/sources.list.d/arm64.list && \
    sed -i 's|http://archive.ubuntu.com/ubuntu/|http://ports.ubuntu.com/ubuntu-ports/|' /etc/apt/sources.list.d/arm64.list && \
    sed -i 's|http://security.ubuntu.com/ubuntu/|http://ports.ubuntu.com/ubuntu-ports/|' /etc/apt/sources.list.d/arm64.list

# Enable multi-arch for arm64 packages (needed for cross-compilation linking)
RUN dpkg --add-architecture arm64 && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
    libgbm-dev:arm64 \
    libdrm-dev:arm64

# Install Rust
COPY rustup-init.sh /tmp/rustup-init.sh
RUN sh /tmp/rustup-init.sh -y --default-toolchain stable && rm /tmp/rustup-init.sh
ENV PATH="/root/.cargo/bin:${PATH}"
RUN rustup target add aarch64-unknown-linux-gnu

RUN apt-get clean && \
    rm -rf /var/lib/apt/lists/*

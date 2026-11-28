# A Linux image that runs gpui_wgpu's GPU pixel tests on a software Vulkan
# driver (Mesa's lavapipe), for machines without a headless GPU adapter.
FROM rust:1.100.0-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        clang cmake lld libasound2-dev libfontconfig-dev libglib2.0-dev \
        libssl-dev libvulkan1 libwayland-dev libx11-xcb-dev \
        libxkbcommon-x11-dev libzstd-dev mesa-vulkan-drivers pkg-config \
    && rm -rf /var/lib/apt/lists/*

# lavapipe is the only Vulkan driver in the image, so wgpu picks it.
ENV WGPU_BACKEND=vulkan
WORKDIR /zed

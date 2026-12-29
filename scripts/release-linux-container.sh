#!/usr/bin/env bash
# Builds and tests the Linux release archives inside an Ubuntu 22.04
# container (release.yml), so that they run on glibc 2.35 and the libstdc++
# of GCC 12 whatever the runner's own versions are.
#
#   release-linux-container.sh build PLATFORM RUST_TARGET STAGE
#   release-linux-container.sh smoke PREFIX VERSION THREADS_TEST
#
# Run from the repository root. The build uses the host's Rust toolchain.
set -euo pipefail

IMAGE=ubuntu:22.04@sha256:f8094bc50f643efc04935a4bc01e4050c7e117cfaefc6653c8215aa876f7762f

# Inside the container: install packages, then drop root.
inside() {
    local packages=$1
    shift
    export DEBIAN_FRONTEND=noninteractive
    apt-get -o Acquire::Retries=5 update -qq
    # shellcheck disable=SC2086
    apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends $packages > /dev/null
    ldd --version | sed -n 1p
    exec setpriv --reuid="$HOST_UID" --regid="$HOST_GID" --clear-groups env HOME=/tmp "$@"
}

# On the host: run a command in the container with the same paths.
outside() {
    local packages=$1 mounts=()
    shift
    if [ -n "${RUST_SYSROOT:-}" ]; then
        mounts=(-v "$RUST_SYSROOT:$RUST_SYSROOT:ro" -e "PATH=$RUST_SYSROOT/bin:/usr/bin:/bin")
    fi
    if [ -n "${PREFIX:-}" ]; then mounts+=(-v "$PREFIX:$PREFIX"); fi
    docker run --rm -v "$PWD:$PWD" -w "$PWD" -e "HOST_UID=$(id -u)" -e "HOST_GID=$(id -g)" \
        -e HCC_COMMIT -e CARGO_HOME=/tmp/cargo "${mounts[@]}" "$IMAGE" \
        bash scripts/release-linux-container.sh inside "$packages" "$@"
}

case "$1" in
    inside)
        shift
        inside "$@"
        ;;
    build)
        RUST_SYSROOT=$(rustc --print sysroot)
        mkdir -p "$4" build/llvm-cache
        outside "gcc libc6-dev make pkg-config python3 curl ca-certificates zstd xz-utils binutils" \
            bash -euo pipefail -c 'cargo build --profile dist --locked --target "$2"
                python3 scripts/bundle_llvm.py "$1" "$3"' build "$2" "$3" "$4"
        ;;
    smoke)
        PREFIX=$2
        outside "binutils libc6-dev libstdc++6" bash scripts/release_smoke.sh "$2" "$3" "$4"
        ;;
    *)
        echo "unknown command $1" >&2
        exit 2
        ;;
esac

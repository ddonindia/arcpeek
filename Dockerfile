# =============================================================================
# Stage 1 – Builder
# =============================================================================
# Base: official Rust image (Debian bookworm, aarch64-compatible).
FROM rust:1.96-bookworm AS builder

# ── System build dependencies ─────────────────────────────────────────────────
# Verified against `ldd target/release/arcpeek-cli`:
#
#   g++ / libstdc++-12-dev
#       unrar_sys compiles ~45 vendored C++14 source files via the `cc` crate.
#       No external libunrar package exists or is needed.
#
#   liblzma-dev
#       xz2 crate links dynamically against system liblzma (liblzma.so.5).
#
#   libfuse3-dev
#       fuser crate generates FUSE3 bindings.  Provides libfuse3.so.4 and the
#       fuse3 headers.
#
#   pkg-config
#       Used by lzma-sys and fuser-sys to locate the above libraries.
#
# Every other C dependency (bzip2, zstd, sha1, blake2, …) is vendored inside
# its respective crate and compiled statically — no extra packages required.
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential \
        g++ \
        pkg-config \
        liblzma-dev \
        libfuse3-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

# ── Dependency caching trick ──────────────────────────────────────────────────
# Copy only manifests first.  Build stub crates so the full dependency graph
# is compiled in its own Docker layer.  Changing application source code will
# then only rerun the final `cargo build`, not re-download/recompile deps.
COPY Cargo.toml Cargo.lock ./
COPY arcpeek-core/Cargo.toml arcpeek-core/
COPY arcpeek-cli/Cargo.toml  arcpeek-cli/

RUN mkdir -p arcpeek-core/src arcpeek-cli/src \
    && echo "pub fn placeholder() {}" > arcpeek-core/src/lib.rs \
    && echo "fn main() {}"           > arcpeek-cli/src/main.rs \
    && cargo build --release 2>&1 | tail -5 || true \
    && rm -f arcpeek-core/src/lib.rs arcpeek-cli/src/main.rs

# ── Real source ───────────────────────────────────────────────────────────────
COPY arcpeek-core arcpeek-core/
COPY arcpeek-cli  arcpeek-cli/

# Force Cargo to recognise the changed sources
RUN find arcpeek-core/src arcpeek-cli/src -name "*.rs" -exec touch {} +

RUN cargo build --release


# =============================================================================
# Stage 2 – Runtime
# =============================================================================
FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="arcpeek" \
      org.opencontainers.image.description="FUSE-based archive filesystem" \
      org.opencontainers.image.source="https://github.com/youruser/arcpeek"

# ── Runtime libraries ─────────────────────────────────────────────────────────
# Exact set derived from `ldd target/release/arcpeek-cli`:
#
#   fuse3            → provides fusermount3 + libfuse3.so.4
#   liblzma5         → XZ/LZMA decompression (xz2 crate)
#   libstdc++6       → C++ runtime (unrar_sys compiled C++ objects)
#   libgcc-s1        → GCC low-level runtime
#   libc6            → always present in debian:bookworm-slim
#
# No libunrar package. unrar_sys statically compiles its own unrar C++ code.
RUN apt-get update && apt-get install -y --no-install-recommends \
        fuse3 \
        liblzma5 \
        libstdc++6 \
        libgcc-s1 \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && echo "user_allow_other" >> /etc/fuse.conf

# ── Binary ────────────────────────────────────────────────────────────────────
COPY --from=builder /build/target/release/arcpeek-cli /usr/local/bin/arcpeek

# ── Working directories ───────────────────────────────────────────────────────
# /archives  → bind-mount archive files here (read-only)
# /mnt       → FUSE mountpoints are created inside here at runtime
# /cache     → persistent inode/block cache (survives restarts via named volume)
RUN mkdir -p /archives /mnt /cache

VOLUME ["/archives", "/mnt", "/cache"]

ENTRYPOINT ["/usr/local/bin/arcpeek"]
CMD ["--help"]

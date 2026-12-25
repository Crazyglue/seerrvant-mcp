# syntax=docker/dockerfile:1

# Alpine builds a static binary, so the final image needs no system libraries.
FROM rust:1.100-alpine AS builder

ARG TARGETARCH
WORKDIR /build

RUN apk add --no-cache musl-dev

COPY Cargo.toml Cargo.lock ./
COPY src ./src

# Build into a cached target directory and copy the binary out within the
# same RUN, since cache mounts don't survive the build stage. Each platform
# gets its own, so building for several at once doesn't mix their files.
ENV CARGO_TARGET_DIR=/target
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=seerrvant-mcp-target-$TARGETARCH,target=/target,sharing=locked \
    cargo build --release --locked \
    && cp /target/release/seerrvant-mcp /seerrvant-mcp

FROM gcr.io/distroless/static-debian13:nonroot

# `source` links the image to the repo on GitHub's registry.
LABEL org.opencontainers.image.title="seerrvant-mcp" \
      org.opencontainers.image.description="MCP server for Seerr where each person signs in and acts as themselves" \
      org.opencontainers.image.source="https://github.com/Crazyglue/seerrvant-mcp" \
      org.opencontainers.image.licenses="MIT"

COPY --from=builder /seerrvant-mcp /usr/local/bin/seerrvant-mcp

# Never run as root, even if the base image's default changes. Numeric, so
# Kubernetes can check it with runAsNonRoot.
USER 65532:65532

EXPOSE 8080

# This image has no shell or curl, so the binary checks itself.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["/usr/local/bin/seerrvant-mcp", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/seerrvant-mcp"]

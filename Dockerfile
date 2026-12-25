# syntax=docker/dockerfile:1

# Alpine builds a static binary, so the final image needs no system libraries.
FROM rust:1.100-alpine AS builder

WORKDIR /build

RUN apk add --no-cache musl-dev

# Compile the dependencies on their own first, against an empty program, so
# this slow layer is reused until Cargo.toml or Cargo.lock changes.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && touch src/lib.rs && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked

# Cargo compares file times, and the real files can be older than the empty
# ones it just built.
COPY src ./src
RUN touch src/lib.rs src/main.rs && cargo build --release --locked

FROM gcr.io/distroless/static-debian13:nonroot

# `source` links the image to the repo on GitHub's registry.
LABEL org.opencontainers.image.title="seerrvant-mcp" \
      org.opencontainers.image.description="MCP server for Seerr where each person signs in and acts as themselves" \
      org.opencontainers.image.source="https://github.com/Crazyglue/seerrvant-mcp" \
      org.opencontainers.image.licenses="MIT"

COPY --from=builder /build/target/release/seerrvant-mcp /usr/local/bin/seerrvant-mcp

# Never run as root, even if the base image's default changes. Numeric, so
# Kubernetes can check it with runAsNonRoot.
USER 65532:65532

EXPOSE 8080

# This image has no shell or curl, so the binary checks itself.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["/usr/local/bin/seerrvant-mcp", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/seerrvant-mcp"]

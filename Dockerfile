# Build stage
FROM rust:1.75-bookworm AS builder

WORKDIR /build

# Install dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

# Copy manifests
COPY Cargo.toml Cargo.lock ./
COPY src ./src

# Build release binary
RUN cargo build --release

# Runtime stage
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl3 \
    curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Copy binary from builder
COPY --from=builder /build/target/release/lumina-tee /app/lumina-tee
COPY --from=builder /build/target/release/healthcheck /app/healthcheck

# Create data directory
RUN mkdir -p /app/data

# Non-root user for security
RUN useradd -r -u 1000 tee && chown -R tee:tee /app
USER tee

EXPOSE 2121 2121/udp 8080

ENTRYPOINT ["/app/lumina-tee"]

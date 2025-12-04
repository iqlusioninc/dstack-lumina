# Lumina + dstack TEE Integration: Technical Specification

**Trustless Celestia data verification within Intel TDX confidential VMs represents a novel architecture for verifiable data availability.** This specification provides everything needed to deploy a Lumina light node inside dstack, bind Celestia data commitments to TDX attestations, and create provably correct DA verification from within a hardware enclave. The integration enables applications to prove they received specific blockchain data without trusting any intermediary.

## Architecture overview and key constraints

The fundamental design challenge is that **Lumina does not expose a JSON-RPC server**—it provides a native Rust API via the `lumina_node::node::Node` struct. This means the TEE application must embed Lumina directly rather than connecting to a sidecar service. The resulting architecture uses a single Rust binary that initializes Lumina, performs DA sampling, and communicates with the dstack runtime for attestation.

The dstack runtime exposes its API through `/var/run/dstack.sock`, providing TDX quote generation with up to **64 bytes** of custom report data. Since Celestia block headers contain the Data Availability Header (DAH) commitment, we can bind verified DAH roots to hardware attestations—proving cryptographically that specific data was available at specific heights.

**Core components in the architecture:**

- **Lumina Node** (embedded): Performs header sync and Data Availability Sampling via P2P
- **dstack-guest-agent**: Provides TDX attestation via Unix socket API
- **Application Logic**: Coordinates sync status checks, blob retrieval, and attestation generation
- **libp2p Stack**: Handles P2P networking for Celestia protocols (header-ex, shrex-nd, gossipsub)

## Lumina API interface specification

### Node initialization and configuration

Lumina uses a builder pattern for node construction. The `Network` enum determines which Celestia network to connect to, automatically configuring appropriate bootnodes:

```rust
use lumina_node::blockstore::RedbBlockstore;
use lumina_node::network::Network;
use lumina_node::node::Node;
use lumina_node::store::RedbStore;
use redb::Database;
use std::sync::Arc;

pub async fn create_lumina_node(
    db_path: &str,
    network: Network,
) -> Result<Node<RedbBlockstore, RedbStore>, Box<dyn std::error::Error>> {
    let db = tokio::task::spawn_blocking({
        let path = db_path.to_string();
        move || Database::create(path)
    }).await??;
    let db = Arc::new(db);
    
    let store = RedbStore::new(db.clone()).await?;
    let blockstore = RedbBlockstore::new(db);
    
    let node = Node::builder()
        .store(store)
        .blockstore(blockstore)
        .network(network)
        .listen([
            "/ip4/0.0.0.0/tcp/2121".parse()?,
            "/ip4/0.0.0.0/udp/2121/quic-v1".parse()?,
        ])
        .start()
        .await?;
    
    Ok(node)
}
```

### Available Node methods for the TEE application

| Method | Signature | Purpose |
|--------|-----------|---------|
| `wait_connected()` | `async fn wait_connected(&self) -> Result<()>` | Blocks until peer connections established |
| `wait_connected_trusted()` | `async fn wait_connected_trusted(&self) -> Result<()>` | Waits for trusted peer connection |
| `syncer_info()` | `async fn syncer_info(&self) -> Result<SyncerInfo>` | Returns current sync status |
| `get_header_by_height(h)` | `async fn get_header_by_height(&self, u64) -> Result<ExtendedHeader>` | Retrieves synced header |
| `request_header_by_height(h)` | `async fn request_header_by_height(&self, u64) -> Result<ExtendedHeader>` | Requests header from network |
| `get_network_head_header()` | `async fn get_network_head_header(&self) -> Result<ExtendedHeader>` | Gets latest network head |
| `get_sampling_metadata(h)` | `async fn get_sampling_metadata(&self, u64) -> Result<SamplingMetadata>` | DAS results for height |
| `connected_peers()` | `async fn connected_peers(&self) -> Result<Vec<PeerId>>` | Lists connected peers |
| `local_peer_id()` | `fn local_peer_id(&self) -> &PeerId` | Returns local P2P identity |

### Namespace and blob handling

Celestia uses **29-byte namespaces** (1 byte version + 28 bytes ID). For user data, version 0 namespaces use up to 10 meaningful bytes:

```rust
use celestia_types::nmt::Namespace;
use celestia_types::{Blob, AppVersion};

// Create a v0 namespace for your application
const MY_NAMESPACE: Namespace = Namespace::const_v0([
    0x00, 0x00, 0x00, 0x00, 0x00, 
    0x00, 0x00, 0x00, 0xDE, 0xAD  // Last bytes are significant
]);

// Create a blob
let blob = Blob::new(
    MY_NAMESPACE,
    b"Hello from TEE!".to_vec(),
    AppVersion::V2,
)?;

// The commitment is the cryptographic binding
let commitment = &blob.commitment;  // Used for inclusion proofs
```

### Sync status monitoring

```rust
use std::time::Duration;
use tokio::time::timeout;

pub async fn wait_for_sync<B, S>(
    node: &Node<B, S>,
    target_height: u64,
    max_wait: Duration,
) -> Result<bool, Box<dyn std::error::Error>> 
where
    B: lumina_node::blockstore::Blockstore,
    S: lumina_node::store::Store,
{
    let deadline = tokio::time::Instant::now() + max_wait;
    
    loop {
        let info = node.syncer_info().await?;
        
        // Check if we've synced past target
        if info.local_head >= target_height {
            // Verify DAS completed for this height
            if let Ok(metadata) = node.get_sampling_metadata(target_height).await {
                if metadata.accepted {
                    return Ok(true);
                }
            }
        }
        
        if tokio::time::Instant::now() > deadline {
            return Ok(false);
        }
        
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
```

## P2P networking configuration

### Required ports and protocols

Celestia light nodes require **port 2121** for P2P communications using TCP and QUIC transports:

| Port | Protocol | Direction | Purpose |
|------|----------|-----------|---------|
| 2121 | TCP | Inbound/Outbound | Primary P2P (header-ex, shrex) |
| 2121 | UDP | Inbound/Outbound | QUIC transport |

### Bootnode addresses by network

**Mainnet (celestia):**
```
/dns4/bootstr-incent-1.celestia.tools/tcp/2121/p2p/12D3KooWBtxdBzToQwnS4ySGpph9PtGmmjEyATkgX3PfhAo4xmf7
/dns4/bootstr-incent-2.celestia.tools/tcp/2121/p2p/12D3KooWNJZyWeCsrKxKrxsNM1RVL2Edp77svvt7Cosa63TggC9m
/dns4/bootstr-incent-3.celestia.tools/tcp/2121/p2p/12D3KooWNzdKcHagtvvr6qtjcPTAdCN6ZBiBLH8FBHbihxqu4GZx
```

**Mocha Testnet (mocha-4):**
```
/dns4/limani.celestia-devops.dev/tcp/2121/p2p/12D3KooWDgG69kXfmSiHjUErN2ahpUC1SXpSfB2urrqMZ6aWC8NS
/dns4/marsellesa.celestia-devops.dev/tcp/2121/p2p/12D3KooWHr2wqFAsMXnPzpFsgxmePgXb8BqpkePebwUgLyZc95bd
/dns4/parainem.celestia-devops.dev/tcp/2121/p2p/12D3KooWHX8xpwg8qkP7kLKmKGtgZvmsopvgxc6Fwtu665QC7G8q
```

**Arabica Devnet (arabica-11):**
```
/dns4/andromeda.celestia-devops.dev/tcp/2121/p2p/12D3KooWKvPXtV1yaQ6e3BRNUHa5Phh8daBwBi3KkGaSSkUPys6D
/dns4/libra.celestia-devops.dev/tcp/2121/p2p/12D3KooWK5aDotDcLsabBmWDazehQLMsDkRyARm1k7f1zGAXqbt4
```

### NAT traversal in containerized TEE

libp2p handles NAT automatically via AutoNAT, Circuit Relay v2, and DCUtR hole punching. For dstack deployments, outbound connections work without special configuration. The container should expose port 2121 for improved connectivity:

```yaml
ports:
  - "2121:2121"      # TCP
  - "2121:2121/udp"  # QUIC
```

## dstack container configuration

### docker-compose.yml for production

```yaml
version: '3.8'

services:
  lumina-tee:
    build:
      context: .
      dockerfile: Dockerfile
    volumes:
      # Mount dstack socket for attestation API
      - /var/run/dstack.sock:/var/run/dstack.sock
      # Persistent storage for Lumina database
      - lumina_data:/app/data
    ports:
      # P2P networking
      - "2121:2121"
      - "2121:2121/udp"
      # Application API (if exposing one)
      - "8080:8080"
    environment:
      - CELESTIA_NETWORK=mocha
      - RUST_LOG=info,lumina_node=debug
      - DATA_PATH=/app/data/lumina.redb
    restart: unless-stopped
    healthcheck:
      test: ["CMD", "/app/healthcheck"]
      interval: 30s
      timeout: 10s
      retries: 3
      start_period: 60s

volumes:
  lumina_data:
    # LUKS2-encrypted by dstack automatically
```

### Dockerfile for Lumina TEE application

```dockerfile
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
```

### app-compose.json for dstack deployment API

```json
{
  "manifest_version": 1,
  "name": "lumina-celestia-tee",
  "runner": "docker-compose",
  "docker_compose_file": "version: '3.8'\nservices:\n  lumina-tee:\n    image: your-registry/lumina-tee:latest\n    volumes:\n      - /var/run/dstack.sock:/var/run/dstack.sock\n      - lumina_data:/app/data\n    ports:\n      - \"2121:2121\"\n      - \"2121:2121/udp\"\n      - \"8080:8080\"\n    environment:\n      - CELESTIA_NETWORK\n      - RUST_LOG\n    restart: unless-stopped\n\nvolumes:\n  lumina_data:",
  "allowed_envs": ["CELESTIA_NETWORK", "RUST_LOG"],
  "kms_enabled": true,
  "public_tcbinfo": true,
  "gateway_enabled": true
}
```

## Attestation integration with Celestia data

### Binding Celestia commitments to TDX quotes

The TDX report_data field accepts **64 bytes** of custom data. The dstack API automatically hashes input data with SHA-256, so we can pass structured commitments:

```rust
use sha2::{Sha256, Digest};
use std::io::Write;

/// Creates a commitment binding Celestia data to attestation
pub fn create_celestia_commitment(
    height: u64,
    dah_root: &[u8; 32],      // Data Availability Header root
    namespace: &[u8; 29],     // Namespace being queried
    blob_commitment: &[u8; 32], // Blob commitment (if specific blob)
) -> [u8; 64] {
    let mut hasher = Sha256::new();
    
    // Include all binding data
    hasher.update(b"celestia-tee-v1");
    hasher.update(&height.to_be_bytes());
    hasher.update(dah_root);
    hasher.update(namespace);
    hasher.update(blob_commitment);
    
    let hash = hasher.finalize();
    
    // Pack into 64-byte report_data
    let mut report_data = [0u8; 64];
    report_data[0..8].copy_from_slice(&height.to_be_bytes());
    report_data[8..40].copy_from_slice(dah_root);
    report_data[40..64].copy_from_slice(&hash[0..24]); // Truncated hash for integrity
    
    report_data
}
```

### dstack attestation API calls

**Using the Unix socket directly (Rust with hyper):**

```rust
use hyper::{Body, Client, Method, Request};
use hyperlocal::{UnixConnector, Uri};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct GetQuoteRequest {
    #[serde(rename = "reportData")]
    report_data: String,
}

#[derive(Deserialize)]
pub struct QuoteResponse {
    pub quote: String,      // Hex-encoded TDX quote
    pub event_log: String,  // JSON event log for RTMR replay
}

pub async fn get_tdx_quote(report_data: &[u8; 64]) -> Result<QuoteResponse, Box<dyn std::error::Error>> {
    let client = Client::unix();
    
    let report_data_hex = format!("0x{}", hex::encode(report_data));
    let body = serde_json::to_string(&GetQuoteRequest {
        report_data: report_data_hex,
    })?;
    
    let uri = Uri::new("/var/run/dstack.sock", "/GetQuote");
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body))?;
    
    let resp = client.request(req).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let quote_resp: QuoteResponse = serde_json::from_slice(&body_bytes)?;
    
    Ok(quote_resp)
}
```

**Alternative: Using GET with query parameter:**

```rust
pub async fn get_tdx_quote_simple(report_data: &[u8; 64]) -> Result<QuoteResponse, Box<dyn std::error::Error>> {
    let client = Client::unix();
    let report_data_hex = format!("0x{}", hex::encode(report_data));
    
    let uri = Uri::new(
        "/var/run/dstack.sock", 
        &format!("/GetQuote?report_data={}", report_data_hex)
    );
    
    let resp = client.get(uri).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let quote_resp: QuoteResponse = serde_json::from_slice(&body_bytes)?;
    
    Ok(quote_resp)
}
```

## Complete application implementation

### Cargo.toml

```toml
[package]
name = "lumina-tee"
version = "0.1.0"
edition = "2021"

[dependencies]
# Lumina and Celestia
lumina-node = "0.5"
celestia-types = "0.5"
redb = "2.0"

# Async runtime
tokio = { version = "1.35", features = ["full"] }

# HTTP client for dstack socket
hyper = { version = "0.14", features = ["client"] }
hyperlocal = "0.8"

# Serialization
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"

# Cryptography
sha2 = "0.10"
hex = "0.4"

# Logging
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }

# Error handling
thiserror = "1.0"
anyhow = "1.0"

[[bin]]
name = "lumina-tee"
path = "src/main.rs"

[[bin]]
name = "healthcheck"
path = "src/healthcheck.rs"
```

### src/main.rs - Complete TEE application

```rust
use anyhow::{Context, Result};
use celestia_types::nmt::Namespace;
use lumina_node::blockstore::RedbBlockstore;
use lumina_node::network::Network;
use lumina_node::node::Node;
use lumina_node::store::RedbStore;
use redb::Database;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn, error};

mod dstack;

// Application namespace for demo
const DEMO_NAMESPACE: Namespace = Namespace::const_v0([
    0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x74, 0x65, 0x65  // "tee" in ASCII
]);

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string())
        )
        .init();
    
    info!("Starting Lumina TEE node...");
    
    // Parse configuration from environment
    let network = match std::env::var("CELESTIA_NETWORK")
        .unwrap_or_else(|_| "mocha".to_string())
        .as_str()
    {
        "mainnet" | "celestia" => Network::Mainnet,
        "mocha" => Network::Mocha,
        "arabica" => Network::Arabica,
        other => {
            warn!("Unknown network '{}', defaulting to Mocha", other);
            Network::Mocha
        }
    };
    
    let data_path = std::env::var("DATA_PATH")
        .unwrap_or_else(|_| "/app/data/lumina.redb".to_string());
    
    // Initialize Lumina node
    let node = create_lumina_node(&data_path, network).await
        .context("Failed to create Lumina node")?;
    
    info!("Lumina node started, local peer ID: {}", node.local_peer_id());
    
    // Wait for P2P connections
    info!("Waiting for peer connections...");
    node.wait_connected().await
        .context("Failed to connect to peers")?;
    
    let peers = node.connected_peers().await?;
    info!("Connected to {} peers", peers.len());
    
    // Get network head and sync
    let head = node.get_network_head_header().await
        .context("Failed to get network head")?;
    
    info!(
        "Network head at height {} with DAH root: 0x{}",
        head.header.height,
        hex::encode(&head.dah.hash())
    );
    
    // Wait for sync to complete for this height
    let target_height = head.header.height.value();
    info!("Waiting for sync and DAS to complete for height {}...", target_height);
    
    let synced = wait_for_sync(&node, target_height, Duration::from_secs(300)).await?;
    
    if !synced {
        error!("Failed to sync to target height within timeout");
        return Err(anyhow::anyhow!("Sync timeout"));
    }
    
    info!("Sync complete! Generating attestation...");
    
    // Create commitment for attestation
    let dah_root = head.dah.hash();
    let commitment = create_celestia_commitment(
        target_height,
        &dah_root,
        &DEMO_NAMESPACE.as_bytes().try_into()?,
    );
    
    // Generate TDX attestation with Celestia commitment
    match dstack::get_tdx_quote(&commitment).await {
        Ok(quote_resp) => {
            info!("TDX Quote generated successfully!");
            info!("Quote length: {} bytes", quote_resp.quote.len() / 2);
            info!("Quote (first 64 chars): {}...", &quote_resp.quote[..64.min(quote_resp.quote.len())]);
            
            // Output attestation proof
            let proof = AttestationProof {
                celestia_height: target_height,
                dah_root: hex::encode(&dah_root),
                namespace: hex::encode(DEMO_NAMESPACE.as_bytes()),
                tdx_quote: quote_resp.quote,
                event_log: quote_resp.event_log,
            };
            
            println!("\n=== CELESTIA TEE ATTESTATION PROOF ===");
            println!("{}", serde_json::to_string_pretty(&proof)?);
        }
        Err(e) => {
            // Running outside TEE (development mode)
            warn!("Could not generate TDX quote (not in TEE?): {}", e);
            info!("Continuing in development mode...");
        }
    }
    
    // Keep node running
    info!("Node running. Press Ctrl+C to stop.");
    tokio::signal::ctrl_c().await?;
    
    Ok(())
}

async fn create_lumina_node(
    db_path: &str,
    network: Network,
) -> Result<Node<RedbBlockstore, RedbStore>> {
    let db = tokio::task::spawn_blocking({
        let path = db_path.to_string();
        move || Database::create(path)
    }).await??;
    let db = Arc::new(db);
    
    let store = RedbStore::new(db.clone()).await?;
    let blockstore = RedbBlockstore::new(db);
    
    let node = Node::builder()
        .store(store)
        .blockstore(blockstore)
        .network(network)
        .listen([
            "/ip4/0.0.0.0/tcp/2121".parse()?,
            "/ip4/0.0.0.0/udp/2121/quic-v1".parse()?,
        ])
        .start()
        .await?;
    
    Ok(node)
}

async fn wait_for_sync<B, S>(
    node: &Node<B, S>,
    target_height: u64,
    max_wait: Duration,
) -> Result<bool>
where
    B: lumina_node::blockstore::Blockstore + Send + Sync,
    S: lumina_node::store::Store + Send + Sync,
{
    let deadline = tokio::time::Instant::now() + max_wait;
    
    loop {
        let info = node.syncer_info().await?;
        
        if let Ok(metadata) = node.get_sampling_metadata(target_height).await {
            if metadata.accepted {
                return Ok(true);
            }
        }
        
        if tokio::time::Instant::now() > deadline {
            return Ok(false);
        }
        
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn create_celestia_commitment(
    height: u64,
    dah_root: &[u8; 32],
    namespace: &[u8; 29],
) -> [u8; 64] {
    let mut hasher = Sha256::new();
    hasher.update(b"celestia-tee-v1");
    hasher.update(&height.to_be_bytes());
    hasher.update(dah_root);
    hasher.update(namespace);
    
    let hash = hasher.finalize();
    
    let mut report_data = [0u8; 64];
    report_data[0..8].copy_from_slice(&height.to_be_bytes());
    report_data[8..40].copy_from_slice(dah_root);
    report_data[40..64].copy_from_slice(&hash[0..24]);
    
    report_data
}

#[derive(serde::Serialize)]
struct AttestationProof {
    celestia_height: u64,
    dah_root: String,
    namespace: String,
    tdx_quote: String,
    event_log: String,
}
```

### src/dstack.rs - dstack API client

```rust
use anyhow::Result;
use hyper::{Body, Client, Method, Request};
use hyperlocal::{UnixClientExt, Uri};
use serde::{Deserialize, Serialize};

const DSTACK_SOCKET: &str = "/var/run/dstack.sock";

#[derive(Serialize)]
struct GetQuoteRequest {
    #[serde(rename = "reportData")]
    report_data: String,
}

#[derive(Deserialize, Debug)]
pub struct QuoteResponse {
    pub quote: String,
    pub event_log: String,
}

#[derive(Deserialize, Debug)]
pub struct InfoResponse {
    pub app_id: String,
    pub instance_id: String,
    pub app_name: Option<String>,
    pub tcb_info: TcbInfo,
}

#[derive(Deserialize, Debug)]
pub struct TcbInfo {
    pub mrtd: String,
    pub rtmr0: String,
    pub rtmr1: String,
    pub rtmr2: String,
    pub rtmr3: String,
}

pub async fn get_tdx_quote(report_data: &[u8; 64]) -> Result<QuoteResponse> {
    let client = Client::unix();
    let report_data_hex = format!("0x{}", hex::encode(report_data));
    
    let body = serde_json::to_string(&GetQuoteRequest {
        report_data: report_data_hex,
    })?;
    
    let uri = Uri::new(DSTACK_SOCKET, "/GetQuote");
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body))?;
    
    let resp = client.request(req).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let quote_resp: QuoteResponse = serde_json::from_slice(&body_bytes)?;
    
    Ok(quote_resp)
}

pub async fn get_info() -> Result<InfoResponse> {
    let client = Client::unix();
    let uri = Uri::new(DSTACK_SOCKET, "/Info");
    
    let resp = client.get(uri).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let info: InfoResponse = serde_json::from_slice(&body_bytes)?;
    
    Ok(info)
}

pub fn is_in_tee() -> bool {
    std::path::Path::new(DSTACK_SOCKET).exists()
}
```

### src/healthcheck.rs - Container health check

```rust
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    // Check if dstack socket exists
    if !std::path::Path::new("/var/run/dstack.sock").exists() {
        eprintln!("dstack socket not found");
        return ExitCode::FAILURE;
    }
    
    // Check if Lumina database exists (indicates successful startup)
    let data_path = std::env::var("DATA_PATH")
        .unwrap_or_else(|_| "/app/data/lumina.redb".to_string());
    
    if !std::path::Path::new(&data_path).exists() {
        eprintln!("Lumina database not found");
        return ExitCode::FAILURE;
    }
    
    ExitCode::SUCCESS
}
```

## Verification and quote validation

### Verifying TDX quotes with dcap-qvl (Rust)

Third parties can verify the attestation using Phala's pure-Rust DCAP verifier:

```rust
use dcap_qvl::collateral::get_collateral_from_pcs;
use dcap_qvl::verify::verify;
use std::time::{SystemTime, UNIX_EPOCH};

pub async fn verify_celestia_attestation(
    quote_hex: &str,
    expected_height: u64,
    expected_dah_root: &[u8; 32],
) -> Result<bool, Box<dyn std::error::Error>> {
    let quote = hex::decode(quote_hex.trim_start_matches("0x"))?;
    
    // Get DCAP collateral from Intel PCS
    let collateral = get_collateral_from_pcs(
        &quote,
        std::time::Duration::from_secs(30)
    ).await?;
    
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs();
    
    // Verify TDX quote signature and TCB
    let tcb_info = verify(&quote, &collateral, now)?;
    
    // Extract report_data from verified quote
    // TDX quote structure: report_data is at offset 568, 64 bytes
    let report_data = &quote[568..632];
    
    // Verify Celestia commitment matches
    let height_bytes = &report_data[0..8];
    let verified_height = u64::from_be_bytes(height_bytes.try_into()?);
    
    let dah_root_bytes = &report_data[8..40];
    
    if verified_height != expected_height {
        return Ok(false);
    }
    
    if dah_root_bytes != expected_dah_root {
        return Ok(false);
    }
    
    println!("TEE verified Celestia height: {}", verified_height);
    println!("TEE verified DAH root: 0x{}", hex::encode(dah_root_bytes));
    println!("TCB status: {:?}", tcb_info);
    
    Ok(true)
}
```

## Local development workflow

### Running the TEE simulator

dstack provides a simulator for local development without actual TDX hardware:

```bash
# Start the simulator
docker run --rm -p 8090:8090 phalanetwork/tappd-simulator:latest

# Set environment for local development
export DSTACK_SIMULATOR_ENDPOINT=http://localhost:8090

# Run your application
cargo run
```

### Testing without TEE

The application gracefully handles missing TEE:

```rust
match dstack::get_tdx_quote(&commitment).await {
    Ok(quote) => { /* Production path */ }
    Err(e) => {
        warn!("Not running in TEE: {}", e);
        // Continue with Lumina functionality for testing
    }
}
```

## Deployment to Phala Cloud

### Using the Phala CLI

```bash
# Install CLI
npm install -g @phala/phala-cli

# Authenticate
phala auth login

# Build and push image
docker build -t your-registry/lumina-tee:latest .
docker push your-registry/lumina-tee:latest

# Deploy to Phala Cloud
phala cvms create \
  --compose docker-compose.yml \
  --name lumina-celestia-tee \
  --env CELESTIA_NETWORK=mocha \
  --env RUST_LOG=info
```

## Security considerations

**RTMR measurements in dstack** bind the application code to hardware attestation. The TDX quote includes:

- **MRTD**: Virtual firmware measurement
- **RTMR0**: VM configuration (CPU, memory)
- **RTMR1**: Kernel measurement
- **RTMR2**: Kernel command line and initrd
- **RTMR3**: Application-specific (compose-hash, app-id, instance-id)

The **report_data** field (64 bytes) contains our Celestia commitment, cryptographically binding the verified DA data to the hardware attestation.

**Trust assumptions**: The TEE guarantees code integrity and isolation. The Celestia light node performs Data Availability Sampling, achieving >99% confidence with ~75 random samples. Combined, this proves that specific Celestia data was verified by a specific, unmodified application running in genuine Intel TDX hardware.

## Conclusion

This specification provides a complete foundation for trustless Celestia data verification within TDX confidential VMs. The key architectural insight—embedding Lumina directly rather than using sidecar JSON-RPC—simplifies deployment while maintaining full DA verification capabilities. The resulting system can generate hardware-bound proofs that specific blockchain data was available at specific heights, enabling new classes of trustless applications including bridges, oracles, and verifiable computation services.
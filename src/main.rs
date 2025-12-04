use anyhow::{Context, Result};
use blockstore::Blockstore;
use celestia_types::nmt::Namespace;
use libp2p::identity::Keypair;
use lumina_node::blockstore::RedbBlockstore;
use lumina_node::network::{canonical_network_bootnodes, network_id, Network};
use lumina_node::node::{Node, NodeConfig};
use lumina_node::store::{RedbStore, SamplingStatus, Store};
use redb::Database;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

mod dstack;

// Application namespace for demo
const DEMO_NAMESPACE: Namespace = Namespace::const_v0([
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x74, 0x65, 0x65, // "tee" in ASCII
]);

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string()))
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

    let data_path =
        std::env::var("DATA_PATH").unwrap_or_else(|_| "/app/data/lumina.redb".to_string());

    // Initialize Lumina node
    let node = create_lumina_node(&data_path, network)
        .await
        .context("Failed to create Lumina node")?;

    info!(
        "Lumina node started, local peer ID: {}",
        node.local_peer_id()
    );

    // Wait for P2P connections
    info!("Waiting for peer connections...");
    node.wait_connected()
        .await
        .context("Failed to connect to peers")?;

    let peers = node.connected_peers().await?;
    info!("Connected to {} peers", peers.len());

    // Get network head and sync
    let head = node
        .get_network_head_header()
        .await
        .context("Failed to get network head")?
        .context("No network head available yet")?;

    let dah_hash = head.dah.hash();
    info!(
        "Network head at height {} with DAH root: 0x{}",
        head.header.height,
        hex::encode(dah_hash.as_bytes())
    );

    // Wait for sync to complete for this height
    let target_height = head.header.height.value();
    info!(
        "Waiting for sync and DAS to complete for height {}...",
        target_height
    );

    let synced = wait_for_sync(&node, target_height, Duration::from_secs(300)).await?;

    if !synced {
        error!("Failed to sync to target height within timeout");
        return Err(anyhow::anyhow!("Sync timeout"));
    }

    info!("Sync complete! Generating attestation...");

    // Create commitment for attestation
    let dah_root: [u8; 32] = dah_hash.as_bytes().try_into().context("DAH hash wrong size")?;
    let namespace_bytes: [u8; 29] = DEMO_NAMESPACE
        .as_bytes()
        .try_into()
        .context("Namespace wrong size")?;
    let commitment = create_celestia_commitment(target_height, &dah_root, &namespace_bytes);

    // Generate TDX attestation with Celestia commitment
    match dstack::get_tdx_quote(&commitment).await {
        Ok(quote_resp) => {
            info!("TDX Quote generated successfully!");
            info!("Quote length: {} bytes", quote_resp.quote.len() / 2);
            info!(
                "Quote (first 64 chars): {}...",
                &quote_resp.quote[..64.min(quote_resp.quote.len())]
            );

            // Output attestation proof
            let proof = AttestationProof {
                celestia_height: target_height,
                dah_root: hex::encode(dah_root),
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
    // Create database
    let db = tokio::task::spawn_blocking({
        let path = db_path.to_string();
        move || Database::create(path)
    })
    .await??;
    let db = Arc::new(db);

    // Create store and blockstore
    let store = RedbStore::new(db.clone()).await?;
    let blockstore = RedbBlockstore::new(db);

    // Generate a new keypair for this node
    let keypair = Keypair::generate_ed25519();

    // Get bootnodes for the network
    let bootnodes: Vec<_> = canonical_network_bootnodes(network).collect();

    // Configure listen addresses
    let listen_on: Vec<_> = [
        "/ip4/0.0.0.0/tcp/2121".parse()?,
        "/ip4/0.0.0.0/udp/2121/quic-v1".parse()?,
    ]
    .into();

    // Build node configuration
    let config = NodeConfig {
        network_id: network_id(network).to_string(),
        p2p_local_keypair: keypair,
        p2p_bootnodes: bootnodes,
        p2p_listen_on: listen_on,
        sync_batch_size: 64,
        blockstore,
        store,
    };

    // Create and start the node
    let node = Node::new(config).await?;

    Ok(node)
}

async fn wait_for_sync<B, S>(
    node: &Node<B, S>,
    target_height: u64,
    max_wait: Duration,
) -> Result<bool>
where
    B: Blockstore,
    S: Store,
{
    let deadline = tokio::time::Instant::now() + max_wait;

    loop {
        let _info = node.syncer_info().await?;

        if let Ok(Some(metadata)) = node.get_sampling_metadata(target_height).await {
            if metadata.status == SamplingStatus::Accepted {
                return Ok(true);
            }
        }

        if tokio::time::Instant::now() > deadline {
            return Ok(false);
        }

        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn create_celestia_commitment(height: u64, dah_root: &[u8; 32], namespace: &[u8; 29]) -> [u8; 64] {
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

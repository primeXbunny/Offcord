pub mod diagnostics;
pub mod discovery;
pub mod manager;

pub use diagnostics::{InterfaceSummary, NetworkDiagnostics, list_local_interfaces};
pub use discovery::{DiscoveredPeer, DiscoveryHandle, start_discovery};
pub use manager::{NetworkCommand, NetworkEvent, NetworkManager, PeerSessionInfo};

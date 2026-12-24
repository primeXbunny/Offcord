pub mod diagnostics;
pub mod discovery;
pub mod manager;

pub use diagnostics::{list_local_interfaces, InterfaceSummary, NetworkDiagnostics};
pub use discovery::{start_discovery, DiscoveredPeer, DiscoveryHandle};
pub use manager::{NetworkCommand, NetworkEvent, NetworkManager, PeerSessionInfo};

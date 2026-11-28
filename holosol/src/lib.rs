//! holosol: a Solana client whose state is relations on a holographic screen.
//!
//! - [`e8`]: bytes as points of E8 x E8 (local word, relation word).
//! - [`screen`]: the boundary. Two lattice-hash factors, local and non-local.
//! - [`diamond`]: causal diamonds between root and tip; rooting precipitates.
//! - [`file`]: bytes at rest as rings of points that rebuild one another.
//! - [`store`]: the diamond and the screen at rest.
//! - [`tx`]: wire transactions and signature checks.
//! - [`policy`]: blocklist, reference ratchet, rate vault.
//! - [`activation`]: stake-gated consensus features.
//! - [`follow`]: follows a cluster over RPC and applies all of the above.
//! - [`fit`]: fits the ratchet's schedule to a replay of mainnet.

pub mod activation;
pub mod diamond;
pub mod e8;
pub mod file;
pub mod fit;
pub mod follow;
pub mod policy;
pub mod rpc;
pub mod screen;
pub mod site;
pub mod store;
pub mod tx;

pub type Slot = u64;

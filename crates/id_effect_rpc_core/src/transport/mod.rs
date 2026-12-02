//! What every frame transport shares: the frame codec ([`frame::decode`], [`frame::encode`]) and
//! the failure tag of a call refused before it ran ([`REJECTED_TAG`]). The transports themselves
//! (WebSocket, server-sent events, WebTransport, the mesh) are the server's
//! (`id_effect_rpc_server::transport`) and the client's (`id_effect_rpc_client::client`).

pub mod frame;

/// The `_tag` of the failure a frame transport answers for a call refused before it ran: an
/// unknown procedure (`status` 404) or a guard's refusal (the guard's status, typically 401 or
/// 403). Members: `status`, `title`, and `tag` (the procedure tag, when the refusal names it).
pub const REJECTED_TAG: &str = "Rejected";

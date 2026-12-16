//! Tato connector process stub.
//!
//! Phase 0 ships an empty binary so packaging and process boundaries are real
//! from day one. Embedding tatotalk-cli (AuthKey + MTProto) comes later and
//! stays out of the gallery binary.

use gallery_ipc::{Capabilities, PROTOCOL_VERSION};

fn main() {
    let caps = Capabilities::default();
    println!("connector-tato stub");
    println!("  gallery IPC protocol draft: {PROTOCOL_VERSION}");
    println!(
        "  advertised capabilities (unused): protocol={}, max_range={}, rpc_block={}",
        caps.protocol, caps.max_range, caps.rpc_block
    );
    println!("  tatotalk-cli is not embedded yet; this process does not dial out.");
    println!("  Gallery must never link this connector or any MTProto crate.");
}

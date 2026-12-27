// The messages and Connect services of proto/, generated from aide.binpb:
// the FileDescriptorSet `make generate` builds with buf
// (`buf build --exclude-source-info --as-file-descriptor-set`), so that a
// build needs neither buf nor protoc. CI checks it matches proto/.

const FILES: &[&str] = &[
    "aide/identity/v1/identity.proto",
    "aide/inbox/v1/inbox.proto",
    "aide/local/v1/local.proto",
    "aide/machine/v1/machine.proto",
    "aide/options/v1/options.proto",
    "aide/relay/v1/relay.proto",
    "aide/screen/v1/screen.proto",
    "aide/session/v1/session.proto",
];

fn main() {
    println!("cargo:rerun-if-changed=aide.binpb");
    connectrpc_build::Config::new()
        .files(FILES)
        .descriptor_set("aide.binpb")
        .include_file("_aide.rs")
        .compile()
        .expect("generating aide-proto");
    fix_register_collision();
}

// MessageService has an RPC named Register, and connectrpc-codegen 0.10
// gives every service's extension trait a `register(router)` method too:
// the generated handlers' `svc.register(ctx, req)` then resolve to the
// extension and do not compile. Calling the RPC by its trait resolves it.
// (The wire name stays /aide.relay.v1.MessageService/Register.)
fn fix_register_collision() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let path = out.join("aide.relay.v1.relay.__connect.rs");
    let src = std::fs::read_to_string(&path).expect("reading the relay services");
    let fixed = src.replace("svc.register(ctx, ", "MessageService::register(&*svc, ctx, ");
    assert_ne!(src, fixed, "aide-proto: the Register collision is gone: remove fix_register_collision");
    std::fs::write(&path, fixed).expect("writing the relay services");
}

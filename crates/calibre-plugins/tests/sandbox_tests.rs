#![deny(warnings)]

use calibre_plugins::{
    Capability, PLUGIN_ABI_VERSION, PluginError, PluginHost, PluginManifest, PluginPolicy,
};
use tempfile::TempDir;

fn base_manifest(caps: Vec<Capability>) -> PluginManifest {
    PluginManifest {
        id: "org.calibre.test".into(),
        name: "Test Plugin".into(),
        version: "0.1.0".into(),
        abi_version: PLUGIN_ABI_VERSION,
        capabilities: caps,
    }
}

#[test]
fn allowed_plugin_executes_and_reads_gated_host_data() {
    let host = PluginHost::new().expect("host");
    let policy = PluginPolicy::default();
    let manifest = base_manifest(vec![
        Capability::MetadataRead,
        Capability::FormatRead,
        Capability::NetworkDenied,
        Capability::FsDenied,
    ]);

    let wat = r#"
        (module
          (import "calibre" "metadata_len" (func $meta_len (result i32)))
          (import "calibre" "metadata_byte" (func $meta_byte (param i32) (result i32)))
          (import "calibre" "format_len" (func $fmt_len (result i32)))
          (func (export "add") (param i32 i32) (result i32)
            local.get 0
            local.get 1
            i32.add)
          (func (export "summary") (result i32)
            (i32.add
              (i32.mul (call $meta_len) (i32.const 100))
              (call $fmt_len)))
          (func (export "first_meta_byte") (result i32)
            (call $meta_byte (i32.const 0)))
        )
    "#;

    let mut plugin = host.load_wat(manifest, wat, &policy).expect("load plugin");
    plugin.set_metadata(b"Dune".to_vec()).expect("set metadata");
    plugin
        .set_format_bytes(b"EPUB-BYTES-12".to_vec())
        .expect("set format");

    assert_eq!(plugin.call_i32_pair("add", 19, 23).expect("add"), 42);
    // metadata len 4 * 100 + format len 13 = 413
    assert_eq!(plugin.call_unit_to_i32("summary").expect("summary"), 413);
    assert_eq!(
        plugin.call_unit_to_i32("first_meta_byte").expect("byte"),
        i32::from(b'D')
    );
    assert!(plugin.remaining_fuel().expect("fuel") < policy.limits.max_fuel);
}

#[test]
fn fuel_exhaustion_traps_cleanly() {
    let host = PluginHost::new().expect("host");
    let policy = PluginPolicy::deny_all().with_max_fuel(500);
    let manifest = base_manifest(vec![Capability::NetworkDenied, Capability::FsDenied]);

    let wat = r#"
        (module
          (func (export "spin") (result i32)
            (loop $l
              br $l)
            (i32.const 0))
        )
    "#;

    let mut plugin = host.load_wat(manifest, wat, &policy).expect("load");
    let err = plugin.call_unit_to_i32("spin").expect_err("must trap");
    assert!(
        matches!(err, PluginError::FuelExhausted),
        "expected FuelExhausted, got {err:?}"
    );
}

#[test]
fn memory_limit_blocks_oversized_module() {
    let host = PluginHost::new().expect("host");
    // 64 KiB = 1 WASM page; reject module declaring 4 pages (256 KiB).
    let policy = PluginPolicy::deny_all().with_max_memory_bytes(64 * 1024);
    let manifest = base_manifest(vec![Capability::NetworkDenied, Capability::FsDenied]);

    let wat = r#"
        (module
          (memory 4)
          (func (export "noop") (result i32) (i32.const 1))
        )
    "#;

    let err = match host.load_wat(manifest, wat, &policy) {
        Ok(_) => panic!("must fail memory limit"),
        Err(e) => e,
    };
    assert!(
        matches!(err, PluginError::MemoryLimitExceeded { .. }),
        "expected MemoryLimitExceeded, got {err:?}"
    );
}

#[test]
fn abi_mismatch_and_denied_capabilities_rejected_before_instantiation() {
    let host = PluginHost::new().expect("host");
    let wat = r#"(module (func (export "id") (param i32) (result i32) local.get 0))"#;

    // ABI mismatch
    let mut bad_abi = base_manifest(vec![]);
    bad_abi.abi_version = PLUGIN_ABI_VERSION + 1;
    let err = match host.load_wat(bad_abi, wat, &PluginPolicy::default()) {
        Ok(_) => panic!("must reject ABI mismatch"),
        Err(e) => e,
    };
    assert!(matches!(err, PluginError::AbiMismatch { .. }));

    // Denied capability under deny_all policy
    let needs_meta = base_manifest(vec![Capability::MetadataRead]);
    let err = match host.load_wat(needs_meta, wat, &PluginPolicy::deny_all()) {
        Ok(_) => panic!("must reject MetadataRead"),
        Err(e) => e,
    };
    assert!(matches!(
        err,
        PluginError::CapabilityDenied {
            capability: Capability::MetadataRead
        }
    ));

    // Undeclared host import blocked even if policy allows MetadataRead
    let wat_meta_import = r#"
        (module
          (import "calibre" "metadata_len" (func $ml (result i32)))
          (func (export "len") (result i32) call $ml)
        )
    "#;
    let no_caps = base_manifest(vec![Capability::NetworkDenied, Capability::FsDenied]);
    let err = match host.load_wat(no_caps, wat_meta_import, &PluginPolicy::default()) {
        Ok(_) => panic!("must reject undeclared capability import"),
        Err(e) => e,
    };
    assert!(matches!(
        err,
        PluginError::CapabilityDenied {
            capability: Capability::MetadataRead
        }
    ));
}

#[test]
fn wasi_filesystem_and_network_imports_are_forbidden() {
    let host = PluginHost::new().expect("host");
    let policy = PluginPolicy::default();
    let manifest = base_manifest(vec![Capability::NetworkDenied, Capability::FsDenied]);

    for (module, name) in [
        ("wasi_snapshot_preview1", "fd_write"),
        ("wasi:sockets/tcp", "connect"),
        ("env", "open_file"),
    ] {
        let wat = format!(
            r#"(module (import "{module}" "{name}" (func $bad)) (func (export "run") (result i32) call $bad i32.const 0))"#
        );
        let err = match host.load_wat(manifest.clone(), &wat, &policy) {
            Ok(_) => panic!("must forbid {module}::{name}"),
            Err(e) => e,
        };
        assert!(
            matches!(err, PluginError::ForbiddenImport { .. }),
            "expected ForbiddenImport for {module}::{name}, got {err:?}"
        );
    }
}

#[test]
fn load_from_files_and_reject_ungranted_host_data_injection() {
    let dir = TempDir::new().expect("tempdir");
    let manifest_path = dir.path().join("manifest.json");
    let wasm_path = dir.path().join("plugin.wat");

    let manifest = base_manifest(vec![Capability::NetworkDenied, Capability::FsDenied]);
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).expect("json"),
    )
    .expect("write manifest");
    std::fs::write(
        &wasm_path,
        r#"(module (func (export "double") (param i32) (result i32) local.get 0 i32.const 2 i32.mul))"#,
    )
    .expect("write wat");

    let host = PluginHost::new().expect("host");
    let mut plugin = host
        .load_from_files(&manifest_path, &wasm_path, &PluginPolicy::deny_all())
        .expect("load from files");

    assert_eq!(plugin.call_i32_to_i32("double", 21).expect("double"), 42);
    assert!(matches!(
        plugin.set_metadata(b"{}".to_vec()),
        Err(PluginError::CapabilityDenied {
            capability: Capability::MetadataRead
        })
    ));
    assert!(matches!(
        plugin.set_format_bytes(b"abc".to_vec()),
        Err(PluginError::CapabilityDenied {
            capability: Capability::FormatRead
        })
    ));
}

use xcbproto_gen::{generate, GenConfig};

use crate::ensure;
use crate::harness::{names, read, repo_root, reset_dir, write};

pub fn run() -> Result<(), String> {
    let root = repo_root();
    let work = root.join("target/acceptance/definition_selection");
    reset_dir(&work);

    let cases: [(&str, &str, &[&str]); 6] = [
        (
            "bad-type.xml",
            "core Broken",
            &["payload", "NoSuchType", "field"],
        ),
        (
            "bad-union.xml",
            "core Broken",
            &["BrokenUnion", "payload", "unsupported"],
        ),
        (
            "bad-import.xml",
            "core Broken",
            &["missing_module", "import"],
        ),
        (
            "bad-conflict.xml",
            "core GetGeometry",
            &["RECTANGLE", "conflicting"],
        ),
        (
            "bad-exprfield.xml",
            "core Broken",
            &["exprfield", "unsupported"],
        ),
        (
            "bad-switch.xml",
            "core Broken",
            &["Missing", "enum", "Bits"],
        ),
    ];

    for (fixture, selection, expected) in cases {
        let case_dir = work.join(fixture.trim_end_matches(".xml"));
        reset_dir(&case_dir);
        let xml = read(&root.join("tests/acceptance/fixtures").join(fixture));
        write(&case_dir.join("input.xml"), &xml);
        write(&case_dir.join("selection.txt"), &format!("{selection}\n"));
        let config = GenConfig {
            release_dir: root.join("vendor/xcb-proto-1.17.0"),
            proto_file: case_dir.join("input.xml"),
            extension_files: Vec::new(),
            selection_file: case_dir.join("selection.txt"),
            lock_file: root.join("lock/xcb-proto-1.17.0.sha256"),
            output_dir: case_dir.join("generated"),
        };
        match generate(&config) {
            Err(error) => {
                let message = error.to_string();
                for token in expected {
                    ensure!(
                        message.contains(token),
                        "{fixture}: error does not identify `{token}`: {message}"
                    );
                }
                ensure!(
                    message.contains("input.xml"),
                    "{fixture}: error does not name the XML input: {message}"
                );
                ensure!(
                    names(&config.output_dir).is_empty(),
                    "{fixture}: failed generation did not fall back cleanly, wrote {:?}",
                    names(&config.output_dir)
                );
                println!("{fixture}: rejected -> {message}");
            }
            Ok(_) => return Err(format!("{fixture}: generation succeeded, but must fail")),
        }
    }

    // One request name defined by two extension inputs is ambiguous. The
    // selection must fail, name both inputs, and write no artifacts (C-2).
    let duplicate_dir = work.join("duplicate-extension-request");
    reset_dir(&duplicate_dir);
    let extension_a = duplicate_dir.join("ext-a.xml");
    let extension_b = duplicate_dir.join("ext-b.xml");
    write(
        &extension_a,
        r#"<?xml version="1.0" encoding="utf-8"?>
<xcb header="dup-a" extension-xname="DUP-A" extension-name="DupA"
    major-version="1" minor-version="0">
  <request name="SameRequest" opcode="0"></request>
</xcb>
"#,
    );
    write(
        &extension_b,
        r#"<?xml version="1.0" encoding="utf-8"?>
<xcb header="dup-b" extension-xname="DUP-B" extension-name="DupB"
    major-version="1" minor-version="0">
  <request name="SameRequest" opcode="0"></request>
</xcb>
"#,
    );
    write(
        &duplicate_dir.join("selection.txt"),
        "extension SameRequest\n",
    );
    let config = GenConfig {
        release_dir: root.join("vendor/xcb-proto-1.17.0"),
        proto_file: root.join("vendor/xcb-proto-1.17.0/src/xproto.xml"),
        extension_files: vec![extension_a.clone(), extension_b.clone()],
        selection_file: duplicate_dir.join("selection.txt"),
        lock_file: root.join("lock/xcb-proto-1.17.0.sha256"),
        output_dir: duplicate_dir.join("generated"),
    };
    let error = generate(&config).expect_err("duplicate extension request must fail");
    let message = error.to_string();
    for token in ["SameRequest", "ext-a.xml", "ext-b.xml"] {
        ensure!(
            message.contains(token),
            "duplicate request error lacks `{token}`: {message}"
        );
    }
    ensure!(
        names(&config.output_dir).is_empty(),
        "duplicate request generation wrote {:?}",
        names(&config.output_dir)
    );
    println!("duplicate extension request: rejected -> {message}");

    // A selection naming a definition that does not exist fails without output.
    let missing_dir = work.join("missing-selection");
    reset_dir(&missing_dir);
    write(&missing_dir.join("selection.txt"), "core NoSuchRequest\n");
    let config = GenConfig {
        release_dir: root.join("vendor/xcb-proto-1.17.0"),
        proto_file: root.join("vendor/xcb-proto-1.17.0/src/xproto.xml"),
        extension_files: Vec::new(),
        selection_file: missing_dir.join("selection.txt"),
        lock_file: root.join("lock/xcb-proto-1.17.0.sha256"),
        output_dir: missing_dir.join("generated"),
    };
    let error = generate(&config).expect_err("missing selection must fail");
    ensure!(
        error.to_string().contains("NoSuchRequest"),
        "missing selection error lacks the name: {error}"
    );

    Ok(())
}

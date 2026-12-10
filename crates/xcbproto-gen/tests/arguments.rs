//! Argument parsing is a pure function over the flag list; these tests do not
//! build or launch the generator binary.

use std::path::Path;

use xcbproto_gen::{apply_arguments, Arguments, GenConfig};

fn config() -> GenConfig {
    GenConfig::from_workspace(Path::new("."))
}

#[test]
fn unknown_argument__names_it_and_leaves_the_configuration_untouched() {
    let mut config = config();
    let before = config.output_dir.clone();
    let error = apply_arguments(&mut config, ["--not-a-flag".to_string()].into_iter())
        .expect_err("an unknown flag must be rejected");
    assert!(
        error.contains("unknown argument `--not-a-flag`"),
        "the error did not name the argument: {error}"
    );
    assert_eq!(
        config.output_dir, before,
        "a rejected flag changed the configuration"
    );
}

#[test]
fn option_without_value__names_the_option() {
    let mut config = config();
    let error = apply_arguments(&mut config, ["--out".to_string()].into_iter())
        .expect_err("a value-less option must be rejected");
    assert!(
        error.contains("missing value for `--out`"),
        "the error did not name the option: {error}"
    );
}

#[test]
fn every_documented_path__lands_in_its_configuration_field() {
    let mut config = config();
    let outcome = apply_arguments(
        &mut config,
        [
            "--release".to_string(),
            "/tmp/release".to_string(),
            "--proto".to_string(),
            "/tmp/proto.xml".to_string(),
            "--selection".to_string(),
            "/tmp/selection.txt".to_string(),
            "--lock".to_string(),
            "/tmp/lock.txt".to_string(),
            "--out".to_string(),
            "/tmp/generated".to_string(),
        ]
        .into_iter(),
    )
    .expect("valid arguments");
    assert_eq!(outcome, Arguments::Run);
    assert_eq!(config.release_dir, Path::new("/tmp/release"));
    assert_eq!(config.proto_file, Path::new("/tmp/proto.xml"));
    assert_eq!(config.selection_file, Path::new("/tmp/selection.txt"));
    assert_eq!(config.lock_file, Path::new("/tmp/lock.txt"));
    assert_eq!(config.output_dir, Path::new("/tmp/generated"));
}

#[test]
fn extension_arguments__append_in_order_then_clear_on_request() {
    let mut config = config();
    config.extension_files.clear();
    apply_arguments(
        &mut config,
        [
            "--extension".to_string(),
            "/tmp/first.xml".to_string(),
            "--extension".to_string(),
            "/tmp/second.xml".to_string(),
        ]
        .into_iter(),
    )
    .expect("extension selection");
    assert_eq!(
        config.extension_files,
        [
            Path::new("/tmp/first.xml").to_path_buf(),
            Path::new("/tmp/second.xml").to_path_buf()
        ],
        "--extension did not append in order"
    );
    apply_arguments(&mut config, ["--no-extension".to_string()].into_iter())
        .expect("clear request");
    assert!(
        config.extension_files.is_empty(),
        "--no-extension did not clear the selection"
    );
}

#[test]
fn help_request__stops_before_applying_later_arguments() {
    let mut config = config();
    let before = config.output_dir.clone();
    let outcome = apply_arguments(
        &mut config,
        ["--help".to_string(), "--out".to_string()].into_iter(),
    )
    .expect("help is not an error");
    assert_eq!(outcome, Arguments::Help);
    assert_eq!(
        config.output_dir, before,
        "--help applied an argument that follows it"
    );
}

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

pub fn reset_dir(path: &Path) {
    if path.exists() {
        fs::remove_dir_all(path).expect("remove old acceptance work dir");
    }
    fs::create_dir_all(path).expect("create acceptance work dir");
}

pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create copy target");
    for entry in fs::read_dir(from).expect("read copy source") {
        let entry = entry.expect("dir entry");
        let source = entry.path();
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&source, &target);
        } else {
            fs::copy(&source, &target).expect("copy file");
        }
    }
}

pub fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let mut file = fs::File::create(path).expect("create file");
    file.write_all(contents.as_bytes()).expect("write file");
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

pub fn assert_file_sets_equal(left: &Path, right: &Path) {
    let mut left_names = names(left);
    let mut right_names = names(right);
    left_names.sort();
    right_names.sort();
    assert_eq!(left_names, right_names, "generated file sets differ");
    for name in left_names {
        let a = fs::read(left.join(&name)).expect("read left artifact");
        let b = fs::read(right.join(&name)).expect("read right artifact");
        assert_eq!(a, b, "artifact `{name}` is not byte-identical");
    }
}

pub fn names(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if !dir.exists() {
        return names;
    }
    for entry in fs::read_dir(dir).expect("read dir") {
        names.push(
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned(),
        );
    }
    names
}

pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if !root.exists() {
        return files;
    }
    for entry in fs::read_dir(root).expect("read dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if entry.file_type().expect("type").is_dir() {
            files.extend(list_files(&path));
        } else {
            files.push(path);
        }
    }
    files.sort();
    files
}

#[macro_export]
macro_rules! ensure {
    ($condition:expr, $($arg:tt)*) => {
        if !$condition {
            return Err(format!($($arg)*));
        }
    };
}

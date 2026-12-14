//! On Windows: whether Tessera runs as a Store package. Never on Linux.

pub fn is_packaged() -> bool {
    false
}

pub fn family_name() -> Option<String> {
    None
}

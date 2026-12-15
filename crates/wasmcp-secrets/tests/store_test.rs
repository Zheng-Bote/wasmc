//! Container format, key handling and store file of `wasmcp-secrets`.

use std::fs;
use std::sync::Arc;

use wasmcp_secrets::{
    HEADER_LEN, KeyKind, KeyMaterial, SecretStoreFile, SecretsError, TAG_LEN, create_key_file,
    decrypt, encrypt, key_kind, read_key_file, validate_name,
};
use zeroize::Zeroizing;

const PASSPHRASE: &str = "correct horse battery";
const PAYLOAD: &str = "version = 1\n\n[secrets]\ndemo = \"vector-value\"\n";
/// Produced by an independent implementation (Python `cryptography` and `argon2-cffi`) with key
/// and nonce `00 01 02 ..` and salt `10 11 12 ..`.
const VECTOR_RAW: &str = "57434647010000000000000000000000000000000000000102030405060708090a0b3167a468ac8aac3b\
     b061a681bbb20b08e0a4e240832655185d0a8aa5204922c46473da93ddec64f918d11acf82f2e0eeabbe\
     d0372967a7515fb8ba515e";
const VECTOR_PASSPHRASE: &str = "574346470101101112131415161718191a1b1c1d1e1f000102030405060708090a0b54efdc2a2668ab44\
     7d88dbce8ef74f17f4fe0adf12f580be58ea6ba908d1d0881ecba8aa2d7935969c2bf6f0e1b33b9830b5\
     d76a25f8dac68466929f99";

fn text(value: &str) -> Zeroizing<String> {
    Zeroizing::new(value.to_owned())
}

fn vector_key() -> KeyMaterial {
    let bytes: Vec<u8> = (0..32).collect();
    KeyMaterial::from_hex(&hex::encode(bytes)).expect("key")
}

fn passphrase() -> KeyMaterial {
    KeyMaterial::from_passphrase(text(PASSPHRASE)).expect("passphrase")
}

// encrypted-secret-store AC-1: the format matches an independent implementation
#[test]
fn test_fixed_vectors_decrypt() {
    for (vector, key, kind) in [
        (VECTOR_RAW, vector_key(), KeyKind::Raw),
        (VECTOR_PASSPHRASE, passphrase(), KeyKind::Passphrase),
    ] {
        let container = hex::decode(vector).expect("hex");
        assert_eq!(key_kind(&container).expect("kind"), kind);
        let plain = decrypt(&container, &key).expect("decrypt");
        assert_eq!(plain.as_slice(), PAYLOAD.as_bytes());
    }
}

// encrypted-secret-store AC-1: every modified byte and every truncation is refused
#[test]
fn test_modified_or_truncated_container_is_refused() {
    let key = vector_key();
    let container = encrypt(PAYLOAD.as_bytes(), &key).expect("encrypt");
    for i in 0..container.len() {
        let mut changed = container.clone();
        changed[i] ^= 0x01;
        assert!(decrypt(&changed, &key).is_err(), "byte {i} was accepted");
    }
    for len in 0..container.len() {
        let err = decrypt(&container[..len], &key).expect_err("truncated");
        if len < HEADER_LEN + TAG_LEN {
            assert!(matches!(err, SecretsError::Truncated), "{len}: {err}");
        }
    }
}

// encrypted-secret-store AC-1: unknown versions, wrong keys and wrong key kinds are named
#[test]
fn test_unsupported_container_and_wrong_key_errors() {
    let key = vector_key();
    let container = encrypt(PAYLOAD.as_bytes(), &key).expect("encrypt");
    let with = |index: usize, value: u8| {
        let mut changed = container.clone();
        changed[index] = value;
        decrypt(&changed, &key).expect_err("refused")
    };
    assert!(matches!(with(0, b'X'), SecretsError::InvalidMagic));
    assert!(matches!(with(4, 9), SecretsError::UnsupportedVersion(9)));
    assert!(matches!(with(5, 7), SecretsError::UnsupportedKdf(7)));

    let other = KeyMaterial::generate().expect("key");
    assert!(matches!(
        decrypt(&container, &other),
        Err(SecretsError::Authentication)
    ));
    assert!(matches!(
        decrypt(&container, &passphrase()),
        Err(SecretsError::KeyKindMismatch { .. })
    ));
}

// encrypted-secret-store AC-1: nonce and salt are fresh for every encryption
#[test]
fn test_nonce_and_salt_are_fresh() {
    let raw = vector_key();
    let (a, b) = (
        encrypt(b"same", &raw).expect("a"),
        encrypt(b"same", &raw).expect("b"),
    );
    assert_eq!(a[6..22], [0u8; 16], "a raw key uses no salt");
    assert_ne!(a[22..34], b[22..34]);

    let pass = passphrase();
    let (a, b) = (
        encrypt(b"same", &pass).expect("a"),
        encrypt(b"same", &pass).expect("b"),
    );
    assert_ne!(a[6..22], b[6..22]);
    assert_ne!(a[22..34], b[22..34]);
}

// encrypted-secret-store AC-2: only a private, regular key file with a valid key is accepted
#[test]
fn test_key_file_checks() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("secrets.key");
    let key = KeyMaterial::generate().expect("key");
    create_key_file(&path, &key).expect("create");
    let sealed = encrypt(b"data", &key).expect("encrypt");
    let read = read_key_file(&path).expect("read");
    assert_eq!(
        decrypt(&sealed, &read).expect("decrypt").as_slice(),
        b"data"
    );
    assert!(matches!(
        create_key_file(&path, &key),
        Err(SecretsError::AlreadyExists(_))
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let link = dir.path().join("link.key");
        symlink(&path, &link).expect("symlink");
        let err = read_key_file(&link).expect_err("symlink").to_string();
        assert!(err.contains("regular file"), "{err}");
        for loose in [0o640, 0o604, 0o660] {
            fs::set_permissions(&path, fs::Permissions::from_mode(loose)).expect("chmod");
            let err = read_key_file(&path).expect_err("loose mode").to_string();
            assert!(err.contains("chmod 600"), "{err}");
        }
    }

    let bad = dir.path().join("bad.key");
    fs::write(&bad, "not-a-key-but-private").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bad, fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    let err = read_key_file(&bad).expect_err("bad key").to_string();
    assert!(!err.contains("not-a-key"), "{err}");
}

// encrypted-secret-store AC-3: the file is private, never overwritten by `create`, and replaced
// as a whole
#[test]
fn test_store_file_roundtrip() {
    let dir = tempfile::tempdir().expect("dir");
    let file = SecretStoreFile::new(dir.path().join("secrets.wcfg"));
    let key = vector_key();
    assert!(matches!(
        file.load(&key),
        Err(SecretsError::StoreMissing(_))
    ));
    file.create(&vector_key(), None).expect("create");
    let again = file.create(&vector_key(), None);
    assert!(matches!(again, Err(SecretsError::AlreadyExists(_))));

    let value = "quote\" back\\slash\nnew line äöü";
    file.update(&key, |s| s.set("b.two", text(value)))
        .expect("set");
    file.update(&key, |s| s.set("a-one", text("value-one")))
        .expect("set");
    let store = file.load(&key).expect("load");
    assert_eq!(store.names().collect::<Vec<_>>(), ["a-one", "b.two"]);
    assert_eq!(store.get("b.two").map(|v| v.as_str()), Some(value));

    let before = fs::read(file.path()).expect("read");
    let err = file.update(&key, |s| s.remove("missing"));
    assert!(matches!(err, Err(SecretsError::UnknownSecret(_))));
    assert_eq!(before, fs::read(file.path()).expect("read"));
    file.update(&key, |s| s.remove("a-one")).expect("remove");
    assert!(file.load(&key).expect("load").get("a-one").is_none());

    let mut left: Vec<String> = fs::read_dir(dir.path())
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["secrets.lock", "secrets.wcfg"],
        "temporary file left"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(file.path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

// encrypted-secret-store AC-2: an oversized key file is refused instead of cut off
#[test]
fn test_oversized_key_file_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("secrets.key");
    create_key_file(&path, &vector_key()).expect("create");
    let mut raw = fs::read_to_string(&path).expect("read");
    raw.push_str(&" ".repeat(191));
    fs::write(&path, &raw).expect("write");
    read_key_file(&path).expect("256 bytes are allowed");
    raw.push_str("garbage");
    fs::write(&path, &raw).expect("write");
    assert!(read_key_file(&path).is_err());
}

// encrypted-secret-store AC-3: a failed `init` leaves no key file behind, and a key file that
// appears in the meantime stops the creation of a passphrase store
#[test]
fn test_create_leaves_no_half_state() {
    let dir = tempfile::tempdir().expect("dir");
    let (store, key_file) = (
        dir.path().join("secrets.wcfg"),
        dir.path().join("secrets.key"),
    );
    let file = SecretStoreFile::new(&store);
    create_key_file(&key_file, &vector_key()).expect("key");
    let before = fs::read(&key_file).expect("key");
    assert!(matches!(
        file.create(&passphrase(), Some(&key_file)),
        Err(SecretsError::AlreadyExists(_))
    ));
    assert!(matches!(
        file.create_with_key_file(&key_file),
        Err(SecretsError::AlreadyExists(_))
    ));
    assert_eq!(before, fs::read(&key_file).expect("key"));
    assert!(!store.exists());
    fs::remove_file(&key_file).expect("remove");

    // The key file can be written, the store cannot.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let registry = dir.path().join("registry");
        fs::create_dir(&registry).expect("dir");
        fs::write(registry.join("secrets.lock"), "").expect("lock");
        fs::set_permissions(&registry, fs::Permissions::from_mode(0o500)).expect("chmod");
        let failing = SecretStoreFile::new(registry.join("secrets.wcfg"));
        let result = failing.create_with_key_file(&key_file);
        fs::set_permissions(&registry, fs::Permissions::from_mode(0o700)).expect("chmod");
        // Root ignores directory permissions; then there is nothing to check.
        if result.is_err() {
            assert!(!key_file.exists(), "key file left behind");
        } else {
            fs::remove_file(&key_file).expect("remove");
        }
    }
    file.create_with_key_file(&key_file).expect("create");
    file.load(&read_key_file(&key_file).expect("key"))
        .expect("load");
}

// encrypted-secret-store AC-3: parallel writers lose no entry
#[test]
fn test_parallel_writers_lose_no_entry() {
    let dir = tempfile::tempdir().expect("dir");
    let file = Arc::new(SecretStoreFile::new(dir.path().join("secrets.wcfg")));
    file.create(&vector_key(), None).expect("create");
    let threads: Vec<_> = (0..16)
        .map(|i| {
            let file = Arc::clone(&file);
            std::thread::spawn(move || {
                file.update(&vector_key(), |s| {
                    s.set(&format!("name-{i}"), text("some-value"))
                })
                .expect("set");
            })
        })
        .collect();
    for t in threads {
        t.join().expect("join");
    }
    assert_eq!(file.load(&vector_key()).expect("load").names().count(), 16);
}

// encrypted-secret-store AC-1: names and values are checked, also in a decrypted payload
#[test]
fn test_invalid_names_values_and_payloads() {
    for name in ["", "a b", "a/b", "ä", "a\nb", &"x".repeat(129)] {
        assert!(validate_name(name).is_err(), "{name:?}");
    }
    let dir = tempfile::tempdir().expect("dir");
    let file = SecretStoreFile::new(dir.path().join("secrets.wcfg"));
    let key = vector_key();
    for payload in [
        "version = 2\n",
        "version = 1\nother = 1\n",
        "version = 1\n[secrets]\nleaky = not-quoted-value\n",
        "version = 1\n[secrets]\nshort = \"abc\"\n",
        "version = 1\n[secrets]\nnested = \" Secret:other\"\n",
        "version = 1\n[secrets]\n\"bad name\" = \"value\"\n",
    ] {
        fs::write(file.path(), encrypt(payload.as_bytes(), &key).expect("enc")).expect("write");
        let err = file.load(&key).expect_err(payload).to_string();
        assert!(!err.contains("not-quoted-value"), "{err}");
    }
    fs::write(file.path(), vec![0u8; 1024 * 1024 + 1]).expect("write");
    assert!(matches!(file.load(&key), Err(SecretsError::TooLarge(_))));
}

// encrypted-secret-store AC-6: `Debug` shows neither keys nor values
#[test]
fn test_debug_shows_no_secret() {
    let dir = tempfile::tempdir().expect("dir");
    let file = SecretStoreFile::new(dir.path().join("secrets.wcfg"));
    file.create(&passphrase(), None).expect("create");
    file.update(&passphrase(), |s| s.set("demo", text("value-in-store")))
        .expect("set");
    let shown = format!(
        "{:?} {:?} {:?}",
        file.load(&passphrase()).expect("load"),
        passphrase(),
        vector_key()
    );
    assert!(
        shown.contains("demo") && shown.contains("REDACTED"),
        "{shown}"
    );
    for secret in ["value-in-store", PASSPHRASE, "000102", "[0, 1, 2"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

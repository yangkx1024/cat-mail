//! Passphrase-encrypted `age` v1 stream (<https://age-encryption.org/v1>) used for
//! backups that include stored passwords; `age -d` can also decrypt these files.
//!
//! Format summary:
//! - A text header with a single `scrypt` recipient stanza wraps a random 16-byte file key,
//!   authenticated by a header MAC under that key.
//! - The payload streams in 64 KiB plaintext chunks sealed with ChaCha20-Poly1305 under a
//!   HKDF-derived payload key. Chunk nonces encode the chunk counter and final-chunk flag
//!   to detect tampering, reordering, or truncation on read.
//! - Only `scrypt` passphrase stanzas are supported; key-encrypted `age` files are
//!   rejected.

use std::io::{self, BufRead, Read, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as BASE64;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{hkdf, hmac};
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};

use crate::{Error, Result};

/// Magic prefix shared by all `age` format versions.
pub(super) const MAGIC: &[u8] = b"age-encryption.org/";

const VERSION: &str = "age-encryption.org/v1";
const RECIPIENT: &str = "-> scrypt ";
const FOOTER: &str = "---";
const SCRYPT_LABEL: &[u8] = b"age-encryption.org/v1/scrypt";

/// `scrypt` work factor `log2(N)` with `r = 8, p = 1` (~256 MiB and ~1s, matching `age`).
const WORK_FACTOR: u8 = 18;
/// Upper bound on accepted `scrypt` work factors when decrypting (1 GiB at 20) to bound
/// memory allocation from untrusted files.
const MAX_WORK_FACTOR: u8 = 20;

const FILE_KEY: usize = 16;
const SALT: usize = 16;
const KEY: usize = 32;
const TAG: usize = 16;
/// Plaintext chunk size; sealed chunks append `TAG` bytes.
const CHUNK: usize = 64 << 10;
/// Maximum line length accepted in the text header.
const LINE: u64 = 256;

type Secret<const N: usize> = Zeroizing<[u8; N]>;

fn failed(what: &'static str) -> io::Error {
    io::Error::other(what)
}

/// Derives the key-wrapping key by stretching `passphrase` with `scrypt`.
fn wrapping_key(passphrase: &SecretString, salt: &[u8], work_factor: u8) -> Option<Secret<KEY>> {
    let params = scrypt::Params::new(work_factor, 8, 1).ok()?;
    let salt = [SCRYPT_LABEL, salt].concat();
    let mut key = Secret::<KEY>::default();
    scrypt::scrypt(
        passphrase.expose_secret().as_bytes(),
        &salt,
        &params,
        &mut *key,
    )
    .ok()?;
    Some(key)
}

/// Derives a subkey for `info` from `file_key` and `salt` via HKDF-SHA256.
fn derived(file_key: &[u8], salt: &[u8], info: &[u8]) -> Secret<KEY> {
    let mut key = Secret::<KEY>::default();
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(file_key)
        .expand(&[info], hkdf::HKDF_SHA256)
        .and_then(|okm| okm.fill(&mut *key))
        .expect("a SHA-256 output is a length HKDF-SHA256 gives");
    key
}

fn header_mac_key(file_key: &[u8]) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, &*derived(file_key, &[], b"header"))
}

fn sealing(key: &[u8; KEY]) -> LessSafeKey {
    let key = UnboundKey::new(&CHACHA20_POLY1305, key);
    LessSafeKey::new(key.expect("a key of the length ChaCha20-Poly1305 takes"))
}

/// Builds the 12-byte STREAM nonce from chunk `counter` and the `last`-chunk flag.
fn chunk_nonce(counter: u64, last: bool) -> Nonce {
    let mut nonce = [0; 12];
    nonce[3..11].copy_from_slice(&counter.to_be_bytes());
    nonce[11] = u8::from(last);
    Nonce::assume_unique_for_key(nonce)
}

/// Encrypts a byte stream under a passphrase; callers must invoke [`finish`](Self::finish)
/// to emit the authenticated final chunk, otherwise readers report truncation.
pub(super) struct Writer<W: Write> {
    out: W,
    key: LessSafeKey,
    counter: u64,
    /// Buffered plaintext; full chunks wait for more bytes so only the last chunk sets
    /// the final-chunk flag.
    pending: Zeroizing<Vec<u8>>,
    /// Latched on write error so drop-time writes (such as gzip trailers) cannot append
    /// unsealed or out-of-sequence bytes.
    failed: bool,
}

impl<W: Write> Writer<W> {
    /// Writes the `age` header to `out` (~1s for `scrypt` key stretching).
    pub fn new(out: W, passphrase: &SecretString) -> io::Result<Self> {
        Self::with_work_factor(out, passphrase, WORK_FACTOR)
    }

    fn with_work_factor(
        mut out: W,
        passphrase: &SecretString,
        work_factor: u8,
    ) -> io::Result<Self> {
        let random = SystemRandom::new();
        let fill = |buf: &mut [u8]| {
            let filled = random.fill(buf);
            filled.map_err(|_| failed("the system gave no random bytes"))
        };
        let mut file_key = Secret::<FILE_KEY>::default();
        fill(&mut *file_key)?;
        let mut salt = [0; SALT];
        fill(&mut salt)?;
        let mut nonce = [0; 16];
        fill(&mut nonce)?;

        let wrapping = wrapping_key(passphrase, &salt, work_factor)
            .ok_or_else(|| failed("the passphrase couldn't be made a key"))?;
        let mut wrapped = file_key.to_vec();
        // Each wrapping key is unique per random salt, so an all-zero nonce is safe.
        sealing(&wrapping)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut wrapped,
            )
            .map_err(|_| failed("the backup's key couldn't be sealed"))?;
        let mut header = format!(
            "{VERSION}\n{RECIPIENT}{} {work_factor}\n{}\n{FOOTER}",
            BASE64.encode(salt),
            BASE64.encode(&wrapped),
        );
        let mac = hmac::sign(&header_mac_key(&*file_key), header.as_bytes());
        header.push(' ');
        header.push_str(&BASE64.encode(mac));
        header.push('\n');
        out.write_all(header.as_bytes())?;
        out.write_all(&nonce)?;
        Ok(Self {
            out,
            key: sealing(&derived(&*file_key, &nonce, b"payload")),
            counter: 0,
            pending: Zeroizing::new(Vec::with_capacity(CHUNK + TAG)),
            failed: false,
        })
    }

    fn seal(&mut self, last: bool) -> io::Result<()> {
        // Reject further writes after any failure (gzip may write trailers on drop).
        if self.failed {
            return Err(failed("the backup couldn't be written"));
        }
        self.failed = true;
        let nonce = chunk_nonce(self.counter, last);
        self.key
            .seal_in_place_append_tag(nonce, Aad::empty(), &mut *self.pending)
            .map_err(|_| failed("the backup couldn't be sealed"))?;
        self.out.write_all(&self.pending)?;
        self.pending.clear();
        self.counter += 1;
        self.failed = false;
        Ok(())
    }

    /// Seals and flushes the final chunk, returning the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.seal(true)?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut rest = data;
        while !rest.is_empty() {
            if self.failed || self.pending.len() == CHUNK {
                self.seal(false)?;
            }
            let (now, later) = rest.split_at(rest.len().min(CHUNK - self.pending.len()));
            self.pending.extend_from_slice(now);
            rest = later;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Decrypted file key extracted from an `age` header via [`unlock`], allowing subsequent
/// reads without repeating the `scrypt` derivation.
#[derive(Clone)]
pub(super) struct FileKey(Secret<FILE_KEY>);

/// Parses the `age` header from `input` and unwraps its [`FileKey`] using `passphrase`
/// (~1s). Fails with [`Error::WrongPassphrase`] or [`Error::Backup`].
pub(super) fn unlock(mut input: impl BufRead, passphrase: &SecretString) -> Result<FileKey> {
    Header::read(&mut input)?.file_key(passphrase)
}

/// Parsed `age` header prior to MAC verification.
struct Header {
    salt: [u8; SALT],
    work_factor: u8,
    wrapped: [u8; FILE_KEY + TAG],
    /// Header bytes covered by the MAC (up through the `---` footer prefix).
    covered: Vec<u8>,
    mac: [u8; 32],
}

impl Header {
    fn read(input: &mut impl BufRead) -> Result<Self> {
        let mut header = Vec::new();
        if line(input, &mut header)? != VERSION {
            return Err(Error::Backup(
                "the backup is encrypted in a way this catmail can't open; update catmail to \
                 restore it"
                    .into(),
            ));
        }
        let recipient = line(input, &mut header)?;
        let Some(arguments) = recipient.strip_prefix(RECIPIENT) else {
            return Err(Error::Backup(
                "this file is encrypted for a key, not with a passphrase: it is not a catmail \
                 backup"
                    .into(),
            ));
        };
        let (salt, work_factor) = arguments.split_once(' ').ok_or_else(header_damaged)?;
        let salt = decoded::<SALT>(salt)?;
        // Enforce canonical decimal encoding (no sign or leading zero).
        let canonical = work_factor.bytes().all(|b| b.is_ascii_digit())
            && !work_factor.starts_with('0')
            && work_factor.len() <= 2;
        let work_factor: u8 = work_factor
            .parse()
            .ok()
            .filter(|_| canonical)
            .ok_or_else(header_damaged)?;
        if work_factor > MAX_WORK_FACTOR {
            return Err(Error::Backup(format!(
                "the backup's passphrase takes more memory to check than catmail gives it \
                 (work factor {work_factor}, at most {MAX_WORK_FACTOR})"
            )));
        }
        let wrapped = decoded::<{ FILE_KEY + TAG }>(&line(input, &mut header)?)?;
        let covered = header.len() + FOOTER.len();
        let footer = line(input, &mut header)?;
        let mac = footer
            .strip_prefix(FOOTER)
            .and_then(|s| s.strip_prefix(' '));
        let mac = decoded::<32>(mac.ok_or_else(header_damaged)?)?;
        header.truncate(covered);
        Ok(Self {
            salt,
            work_factor,
            wrapped,
            covered: header,
            mac,
        })
    }

    /// Unwraps and authenticates the file key using `passphrase`.
    fn file_key(&self, passphrase: &SecretString) -> Result<FileKey> {
        let wrapping =
            wrapping_key(passphrase, &self.salt, self.work_factor).ok_or_else(header_damaged)?;
        let mut unwrapped = Zeroizing::new(self.wrapped);
        let opened = sealing(&wrapping)
            .open_in_place(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut *unwrapped,
            )
            .map_err(|_| Error::WrongPassphrase)?;
        let mut key = Secret::<FILE_KEY>::default();
        key.copy_from_slice(opened);
        let key = FileKey(key);
        if !self.is_under(&key) {
            return Err(header_damaged());
        }
        Ok(key)
    }

    /// Returns `true` if `key` authenticates the header MAC.
    fn is_under(&self, key: &FileKey) -> bool {
        hmac::verify(&header_mac_key(&*key.0), &self.covered, &self.mac).is_ok()
    }
}

/// Reads the next header line (without trailing `\n`) and appends raw bytes to `header`.
fn line(input: &mut impl BufRead, header: &mut Vec<u8>) -> Result<String> {
    let start = header.len();
    let read = input.by_ref().take(LINE).read_until(b'\n', header);
    read.map_err(super::damaged)?;
    match header[start..].split_last() {
        Some((b'\n', line)) => {
            let line = std::str::from_utf8(line);
            Ok(line.map_err(|_| header_damaged())?.to_owned())
        }
        _ => Err(header_damaged()),
    }
}

/// Decrypts an `age` stream written by [`Writer`], verifying each chunk's tag before
/// exposing any plaintext bytes and failing with `InvalidData` or `UnexpectedEof` on
/// tampering or truncation.
pub(super) struct Reader<R: BufRead> {
    input: R,
    key: LessSafeKey,
    counter: u64,
    /// Current decrypted chunk and read offset within it.
    chunk: Zeroizing<Vec<u8>>,
    read: usize,
    ended: bool,
}

impl<R: BufRead> Reader<R> {
    /// Reads and verifies the header against `key` (from [`unlock`]), failing with
    /// [`Error::Backup`] if `input` was encrypted with a different file key.
    pub fn new(mut input: R, key: &FileKey) -> Result<Self> {
        if !Header::read(&mut input)?.is_under(key) {
            return Err(Error::Backup(
                "the backup isn't the file its passphrase opened: it was changed since".into(),
            ));
        }
        let mut nonce = [0; 16];
        let read = input.read_exact(&mut nonce);
        read.map_err(super::damaged)?;
        Ok(Self {
            input,
            key: sealing(&derived(&*key.0, &nonce, b"payload")),
            counter: 0,
            chunk: Zeroizing::new(Vec::with_capacity(CHUNK + TAG)),
            read: 0,
            ended: false,
        })
    }
}

fn header_damaged() -> Error {
    Error::Backup("the backup is damaged: its encryption header isn't one catmail wrote".into())
}

/// Decodes unpadded base64 into a fixed-size `[u8; N]` array.
fn decoded<const N: usize>(text: &str) -> Result<[u8; N]> {
    let bytes = BASE64.decode(text).map_err(|_| header_damaged())?;
    bytes.try_into().map_err(|_| header_damaged())
}

/// Returns `true` when `input` is at EOF, retrying `Interrupted` reads.
fn at_end(input: &mut impl BufRead) -> io::Result<bool> {
    loop {
        match input.fill_buf() {
            Ok(left) => return Ok(left.is_empty()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

impl<R: BufRead> Reader<R> {
    /// Reads and authenticates the next encrypted chunk.
    fn next_chunk(&mut self) -> io::Result<()> {
        let sealed = CHUNK + TAG;
        self.chunk.clear();
        self.input
            .by_ref()
            .take(sealed as u64)
            .read_to_end(&mut self.chunk)?;
        // Either a short chunk or EOF immediately after a full chunk marks the final chunk.
        let last = self.chunk.len() < sealed || at_end(&mut self.input)?;
        // Reject truncated chunks; only chunk 0 may contain empty plaintext (empty stream).
        if self.chunk.len() < TAG || (self.chunk.len() == TAG && self.counter > 0) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the encrypted file ends early",
            ));
        }
        let nonce = chunk_nonce(self.counter, last);
        let opened = self
            .key
            .open_in_place(nonce, Aad::empty(), &mut self.chunk)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the encrypted file was changed or cut short",
                )
            })?
            .len();
        self.chunk.truncate(opened);
        self.read = 0;
        self.counter += 1;
        self.ended = last;
        Ok(())
    }
}

impl<R: BufRead> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.read == self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            self.next_chunk()?;
        }
        let rest = &self.chunk[self.read..];
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.read += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// Minimal work factor for fast test key derivation.
    const QUICK: u8 = 4;

    fn passphrase() -> SecretString {
        "correct horse".into()
    }

    /// Writer accepting up to `self.0` bytes before failing.
    struct Full(usize);

    impl Write for Full {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > self.0 {
                return Err(io::Error::other("no space left"));
            }
            self.0 -= data.len();
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stream_that_could_not_be_written_takes_nothing_more() {
        let mut writer = Writer::with_work_factor(Full(1024), &passphrase(), QUICK).unwrap();
        // Exceeding `CHUNK` flushes chunk 0 and hits the capacity limit.
        let data = vec![7; CHUNK + 1];
        writer.write_all(&data).unwrap_err();
        // Subsequent writes (such as gzip drop trailers) must keep failing without output.
        writer.write_all(&data).unwrap_err();
        writer.write_all(b"the end").unwrap_err();
        assert!(writer.finish().is_err());
    }

    fn sealed(contents: &[u8]) -> Vec<u8> {
        let mut writer = Writer::with_work_factor(Vec::new(), &passphrase(), QUICK).unwrap();
        // Write in sizes unaligned with `CHUNK`.
        for piece in contents.chunks(50_000) {
            writer.write_all(piece).unwrap();
        }
        writer.finish().unwrap()
    }

    fn opened(file: &[u8]) -> io::Result<Vec<u8>> {
        let key = unlock(Cursor::new(file), &passphrase()).map_err(io::Error::other)?;
        let mut reader = Reader::new(Cursor::new(file), &key).map_err(io::Error::other)?;
        let mut contents = Vec::new();
        reader.read_to_end(&mut contents)?;
        Ok(contents)
    }

    fn payload(file: &[u8]) -> usize {
        let header = file.windows(5).position(|w| w == b"\n--- ").unwrap();
        let footer = file[header + 1..].iter().position(|b| *b == b'\n').unwrap();
        header + 1 + footer + 1 + 16
    }

    #[test]
    fn what_is_sealed_opens_with_its_passphrase() {
        let contents: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        // Nothing, less than a chunk, exactly one and two, and a few with a short last.
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 200_000] {
            let file = sealed(&contents[..len]);
            assert!(file.starts_with(MAGIC));
            let chunks = len.div_ceil(CHUNK).max(1);
            assert_eq!(file.len(), payload(&file) + len + chunks * TAG, "{len}");
            assert_eq!(opened(&file).unwrap(), &contents[..len], "{len}");
        }
    }

    #[test]
    fn another_passphrase_opens_nothing() {
        let file = sealed(b"the passwords");
        let wrong = unlock(Cursor::new(&file), &"correct horse ".into());
        assert!(matches!(wrong, Err(Error::WrongPassphrase)));
    }

    /// Verifies that a key derived from one file opens only that file and rejects others
    /// sealed with the same passphrase.
    #[test]
    fn a_key_opens_the_file_it_came_out_of_and_no_other() {
        let file = sealed(b"the passwords");
        let key = unlock(Cursor::new(&file), &passphrase()).unwrap();
        let mut contents = Vec::new();
        let mut reader = Reader::new(Cursor::new(&file), &key).unwrap();
        reader.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"the passwords");

        let other = sealed(b"the passwords");
        match Reader::new(Cursor::new(&other), &key) {
            Err(Error::Backup(why)) => assert!(why.contains("changed since"), "{why}"),
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("opened"),
        }
    }

    #[test]
    fn a_file_changed_or_cut_short_is_found_out() {
        let contents = vec![7; 2 * CHUNK + 10];
        let file = sealed(&contents);
        let start = payload(&file);
        let sealed_chunk = CHUNK + TAG;
        let fails = |file: &[u8], why: &str| {
            let err = opened(file).expect_err(why);
            let kind = err.kind();
            assert!(
                matches!(
                    kind,
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ),
                "{why}: {err}"
            );
        };

        let mut changed = file.clone();
        *changed.last_mut().unwrap() ^= 1;
        fails(&changed, "a byte of the last chunk changed");
        let mut changed = file.clone();
        changed[start + 5] ^= 1;
        fails(&changed, "a byte of the first chunk changed");

        fails(&file[..file.len() - 1], "cut within the last chunk");
        fails(&file[..start + 2 * sealed_chunk], "cut after a whole chunk");
        fails(&file[..start + sealed_chunk + 3], "cut within a chunk");
        fails(&file[..start], "no payload at all");

        let mut swapped = file[..start].to_vec();
        swapped.extend(&file[start + sealed_chunk..start + 2 * sealed_chunk]);
        swapped.extend(&file[start..start + sealed_chunk]);
        swapped.extend(&file[start + 2 * sealed_chunk..]);
        fails(&swapped, "two chunks the other way round");

        let mut more = file.clone();
        more.extend(&file[start..start + sealed_chunk]);
        fails(&more, "a chunk after the last");

        // Appending an empty final chunk after existing chunks must fail.
        let other = sealed(&[]);
        let mut closed = file[..start + 2 * sealed_chunk].to_vec();
        closed.extend(&other[payload(&other)..]);
        fails(&closed, "an empty chunk at the end");
    }

    #[test]
    fn a_header_that_isnt_ours_is_refused() {
        let file = sealed(b"contents");
        let text = |file: &[u8]| String::from_utf8_lossy(&file[..payload(file) - 16]).into_owned();
        let refused = |file: Vec<u8>| match unlock(Cursor::new(file), &passphrase()) {
            Err(Error::Backup(why)) => why,
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("opened"),
        };
        let with = |header: String| {
            let mut changed = header.into_bytes();
            changed.extend(&file[payload(&file) - 16..]);
            refused(changed)
        };
        let header = text(&file);
        assert!(header.contains(RECIPIENT));

        // Refuse untrusted work factors above `MAX_WORK_FACTOR`.
        let greedy = header.replace(&format!(" {QUICK}\n"), " 30\n");
        assert!(with(greedy).contains("work factor 30"));
        // Verify that the MAC covers the header even with a valid unwrapped key.
        let (kept, mac) = header.rsplit_once(' ').unwrap();
        let flipped = if mac.starts_with('A') { "B" } else { "A" };
        let forged = format!("{kept} {flipped}{}", &mac[1..]);
        assert!(with(forged).contains("encryption header"));
        // Reject key-based `age` files (only `scrypt` passphrases are supported).
        let keyed = header.replace("-> scrypt ", "-> X25519 ");
        assert!(with(keyed).contains("for a key"));
        let later = header.replace("/v1\n", "/v2\n");
        assert!(with(later).contains("update catmail"));
        for bad in [
            header.replace(&format!(" {QUICK}\n"), " 04\n"),
            header.replace(&format!(" {QUICK}\n"), "\n"),
            header.replace("\n--- ", "\n---"),
            header.replace("\n--- ", "\n"),
            format!("age-encryption.org/v1\n{}", "x".repeat(400)),
        ] {
            assert!(with(bad).contains("encryption header"));
        }
        // A file that ends within its first line. Nothing random may follow it here: up
        // to a line break the nonce would read as the rest of the line, and as another
        // version.
        assert!(refused(b"age-encryption.org/v1".to_vec()).contains("encryption header"));
    }

    /// Decrypts a reference fixture generated by `age -p` (v1.3.2) with passphrase
    /// `correct horse battery staple` to verify interoperability.
    #[test]
    fn a_file_the_age_tool_sealed_opens() {
        let file = include_bytes!("age-v1-scrypt.age");
        let passphrase: SecretString = "correct horse battery staple".into();
        let key = unlock(Cursor::new(&file[..]), &passphrase).unwrap();
        let mut reader = Reader::new(Cursor::new(&file[..]), &key).unwrap();
        let mut contents = String::new();
        reader.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "a catmail backup would be here\n");
    }
}

//! A stream sealed with a passphrase, in the age format (<https://age-encryption.org/v1>):
//! what a backup that carries passwords is wrapped in. `age -d` opens one too.
//!
//! A text header names the one recipient, `scrypt`: the passphrase stretched by scrypt
//! wraps a random file key, and a MAC under that key covers the header. The payload
//! follows, in chunks of 64 KiB each sealed with ChaCha20-Poly1305 under a key derived
//! from the file key; the nonce counts the chunks and marks the last, so that one
//! changed, dropped, moved or cut off is found out as it is read.
//!
//! Only this recipient is read or written: a file encrypted for a key isn't a backup.

use std::io::{self, BufRead, Read, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as BASE64;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{hkdf, hmac};
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};

use crate::{Error, Result};

/// What every file of the format begins with, whichever its version.
pub(super) const MAGIC: &[u8] = b"age-encryption.org/";

const VERSION: &str = "age-encryption.org/v1";
const RECIPIENT: &str = "-> scrypt ";
const FOOTER: &str = "---";
const SCRYPT_LABEL: &[u8] = b"age-encryption.org/v1/scrypt";

/// scrypt's N is 2 to this power, with r = 8 and p = 1: 256 MB and about a second, as
/// the age tool writes. A guess at the passphrase costs as much.
const WORK_FACTOR: u8 = 18;
/// The file names its own work factor, and the memory doubles with each step: 1 GB here.
/// More is refused rather than tried.
const MAX_WORK_FACTOR: u8 = 20;

const FILE_KEY: usize = 16;
const SALT: usize = 16;
const KEY: usize = 32;
const TAG: usize = 16;
/// Of plaintext; a sealed chunk has the tag after it.
const CHUNK: usize = 64 << 10;
/// A header's line is far shorter. More without a line's end isn't a header.
const LINE: u64 = 256;

type Secret<const N: usize> = Zeroizing<[u8; N]>;

fn failed(what: &'static str) -> io::Error {
    io::Error::other(what)
}

/// The key that wraps the file key: the passphrase, stretched.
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

/// A key for one purpose (`info`) out of the file key.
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

/// The nonce of the payload's chunk `counter`: the count, and whether it is the last.
fn chunk_nonce(counter: u64, last: bool) -> Nonce {
    let mut nonce = [0; 12];
    nonce[3..11].copy_from_slice(&counter.to_be_bytes());
    nonce[11] = u8::from(last);
    Nonce::assume_unique_for_key(nonce)
}

/// Seals what is written to it with a passphrase. [`finish`](Self::finish) writes the
/// last chunk: without it the file is cut short, and read as such.
pub(super) struct Writer<W: Write> {
    out: W,
    key: LessSafeKey,
    counter: u64,
    /// What isn't sealed yet. A full chunk waits for more to come: the last one is
    /// sealed as the last.
    pending: Zeroizing<Vec<u8>>,
    /// A chunk couldn't be written: the stream ends there.
    failed: bool,
}

impl<W: Write> Writer<W> {
    /// Writes the header to `out`. Takes about a second, to stretch the passphrase.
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
        // One file key per wrapping key (the salt is random), so the nonce is fixed.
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
        // What a failed write left pending is sealed already: nothing more goes after
        // it (gzip writes its end when dropped, after the failure too).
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

    /// Seals the end of the stream, and gives back what it was written to.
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

/// The key an encrypted file's payload is under, taken out of its header with the
/// passphrase ([`unlock`]): what reads the file from then on, without the passphrase
/// and the second stretching it takes.
#[derive(Clone)]
pub(super) struct FileKey(Secret<FILE_KEY>);

/// Opens the header `input` begins with, which takes about a second. Fails with
/// [`Error::WrongPassphrase`], or with [`Error::Backup`] for a file that isn't one a
/// passphrase opens.
pub(super) fn unlock(mut input: impl BufRead, passphrase: &SecretString) -> Result<FileKey> {
    Header::read(&mut input)?.file_key(passphrase)
}

/// A file's header as read, nothing of it believed yet.
struct Header {
    salt: [u8; SALT],
    work_factor: u8,
    wrapped: [u8; FILE_KEY + TAG],
    /// What the MAC covers: the header up to the footer's dashes, not what follows.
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
        // As the format writes it: no sign, no leading zero.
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

    /// Unwraps the file key with the passphrase, stretched.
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

    /// Whether the header was written with `key`: its MAC is under it.
    fn is_under(&self, key: &FileKey) -> bool {
        hmac::verify(&header_mac_key(&*key.0), &self.covered, &self.mac).is_ok()
    }
}

/// The header's next line, without its end; `header` takes it as it was read.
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

/// Reads what a [`Writer`] sealed. Fails with `InvalidData` or `UnexpectedEof` where the
/// file was changed or cut short; nothing of a chunk is given out before the whole of it
/// is known to be what was written.
pub(super) struct Reader<R: BufRead> {
    input: R,
    key: LessSafeKey,
    counter: u64,
    /// The chunk being read out, and how far it has been.
    chunk: Zeroizing<Vec<u8>>,
    read: usize,
    ended: bool,
}

impl<R: BufRead> Reader<R> {
    /// Reads the header from `input`, which is to be the one `key` came out of
    /// ([`unlock`]): another file, or that one written again since, fails with
    /// [`Error::Backup`].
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

/// A value of the header: base64 without padding, of exactly `N` bytes.
fn decoded<const N: usize>(text: &str) -> Result<[u8; N]> {
    let bytes = BASE64.decode(text).map_err(|_| header_damaged())?;
    bytes.try_into().map_err(|_| header_damaged())
}

/// Whether nothing is left to read of `input`.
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
    /// Opens the next chunk.
    fn next_chunk(&mut self) -> io::Result<()> {
        let sealed = CHUNK + TAG;
        self.chunk.clear();
        self.input
            .by_ref()
            .take(sealed as u64)
            .read_to_end(&mut self.chunk)?;
        // A short chunk is the last. So is a full one with nothing after it.
        let last = self.chunk.len() < sealed || at_end(&mut self.input)?;
        // Nothing where a chunk should be; an empty one only ends an empty stream.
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

    /// Quick to stretch: the tests' passphrases guard nothing.
    const QUICK: u8 = 4;

    fn passphrase() -> SecretString {
        "correct horse".into()
    }

    /// Takes the header, then nothing.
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
        // The second chunk's first byte has the first one written.
        let data = vec![7; CHUNK + 1];
        writer.write_all(&data).unwrap_err();
        // What comes after (gzip's end, as it is dropped) fails as well, and no more.
        writer.write_all(&data).unwrap_err();
        writer.write_all(b"the end").unwrap_err();
        assert!(writer.finish().is_err());
    }

    fn sealed(contents: &[u8]) -> Vec<u8> {
        let mut writer = Writer::with_work_factor(Vec::new(), &passphrase(), QUICK).unwrap();
        // In pieces that don't line up with the chunks.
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

    /// The key is one file's: the passphrase isn't stretched again to read it, and
    /// another file sealed with the same passphrase isn't read with it.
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

        // An empty last chunk after others: what cutting the stream at a chunk's end and
        // closing it again would take.
        let other = sealed(&[]);
        let mut closed = file[..start + 2 * sealed_chunk].to_vec();
        closed.extend(&other[payload(&other)..]);
        fails(&closed, "an empty chunk at the end");
    }

    #[test]
    fn a_header_that_isnt_ours_is_refused() {
        let file = sealed(b"contents");
        let text = |file: &[u8]| String::from_utf8_lossy(&file[..payload(file) - 16]).into_owned();
        let with = |header: String| {
            let mut changed = header.into_bytes();
            changed.extend(&file[payload(&file) - 16..]);
            match unlock(Cursor::new(changed), &passphrase()) {
                Err(Error::Backup(why)) => why,
                Err(e) => panic!("{e}"),
                Ok(_) => panic!("opened"),
            }
        };
        let header = text(&file);
        assert!(header.contains(RECIPIENT));

        // The work factor is the file's to name, the memory this computer's to give.
        let greedy = header.replace(&format!(" {QUICK}\n"), " 30\n");
        assert!(with(greedy).contains("work factor 30"));
        // Covered by the MAC, though the key unwraps: a recipient's line changed in a
        // way that still parses can't be (the salt and the work factor make the key), so
        // the MAC itself.
        let (kept, mac) = header.rsplit_once(' ').unwrap();
        let flipped = if mac.starts_with('A') { "B" } else { "A" };
        let forged = format!("{kept} {flipped}{}", &mac[1..]);
        assert!(with(forged).contains("encryption header"));
        // For a key: the age tool's, not a backup.
        let keyed = header.replace("-> scrypt ", "-> X25519 ");
        assert!(with(keyed).contains("for a key"));
        let later = header.replace("/v1\n", "/v2\n");
        assert!(with(later).contains("update catmail"));
        for bad in [
            header.replace(&format!(" {QUICK}\n"), " 04\n"),
            header.replace(&format!(" {QUICK}\n"), "\n"),
            header.replace("\n--- ", "\n---"),
            header.replace("\n--- ", "\n"),
            "age-encryption.org/v1".to_owned(),
            format!("age-encryption.org/v1\n{}", "x".repeat(400)),
        ] {
            assert!(with(bad).contains("encryption header"));
        }
    }

    /// A file the age tool wrote (`age -p`, v1.3.2) with the passphrase
    /// `correct horse battery staple`: what this module reads is the format, not only
    /// what it writes itself.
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

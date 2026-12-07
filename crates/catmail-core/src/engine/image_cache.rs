//! Disk cache for remote images the user chose to display, preventing repeat HTTP
//! requests (and repeat read-tracking hits) on later views.
//!
//! Each URL maps to one file named by its SHA-256 digest, containing the MIME type, a
//! newline, and the image bytes. Images stay separate from `BlobStore` because blobs can
//! be shared with attachments and obey a GC grace period, whereas clearing this cache
//! must delete files immediately. Nothing else references these files, so missing entries
//! simply act as cache misses. The engine's data-directory lock ensures single-writer
//! access.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use catmail_html::remote_image_url;
use catmail_proto::http::RemoteImage;
use sha2::{Digest, Sha256};

/// Maximum cache size before least-recently-used images are evicted.
pub(crate) const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;

/// Filename prefix for temporary files being written; ignored during reads and trimming.
const TEMP_PREFIX: &str = ".tmp";

pub(crate) struct ImageCache {
    dir: PathBuf,
}

impl ImageCache {
    /// Creates a cache backed by `dir`. The directory stays absent until the first image
    /// is stored, and is created with user-only permissions because cached URLs reveal
    /// which messages the user viewed.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Computes the cache path from the normalized URL returned by [`remote_image_url`].
    fn path(&self, url: &str) -> PathBuf {
        let url = remote_image_url(url).unwrap_or_else(|| url.to_owned());
        self.dir.join(hex::encode(Sha256::digest(url.as_bytes())))
    }

    /// Returns cached images matching `urls`. Unreadable files are logged and skipped.
    pub(crate) fn get_many(&self, urls: &[String]) -> Vec<(String, RemoteImage)> {
        urls.iter()
            .filter_map(|url| match self.get(url) {
                Ok(image) => Some((url.clone(), image?)),
                Err(e) => {
                    tracing::warn!(%url, error = %e, "couldn't read a cached image");
                    None
                }
            })
            .collect()
    }

    /// Loads the cached image for `url` and updates its modification time for LRU eviction.
    /// Deletes malformed or truncated files and treats them as misses.
    pub(crate) fn get(&self, url: &str) -> io::Result<Option<RemoteImage>> {
        let path = self.path(url);
        // Open with write access only to update `mtime` for LRU tracking.
        let file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut reader = BufReader::new(file);
        let mut mime_type = Vec::new();
        reader.read_until(b'\n', &mut mime_type)?;
        let mime_type = (mime_type.pop() == Some(b'\n'))
            .then(|| String::from_utf8(mime_type).ok())
            .flatten()
            .filter(|t| t.starts_with("image/"));
        let Some(mime_type) = mime_type else {
            drop(reader);
            remove(&path)?;
            return Ok(None);
        };
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        reader.get_ref().set_modified(SystemTime::now())?;
        Ok(Some(RemoteImage { mime_type, bytes }))
    }

    /// Stores `image` for `url`, replacing any existing entry.
    pub(crate) fn put(&self, url: &str, image: &RemoteImage) -> io::Result<()> {
        catmail_store::create_private_dir(&self.dir)?;
        let mut file = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(&self.dir)?;
        file.write_all(image.mime_type.as_bytes())?;
        file.write_all(b"\n")?;
        file.write_all(&image.bytes)?;
        file.persist(self.path(url)).map_err(|e| e.error)?;
        Ok(())
    }

    /// Returns total bytes used by the cache on disk.
    pub(crate) fn size(&self) -> io::Result<u64> {
        Ok(self.entries()?.iter().map(|e| e.len).sum())
    }

    /// Deletes all cached images and returns the number of bytes freed.
    pub(crate) fn clear(&self) -> io::Result<u64> {
        let mut freed = 0;
        for entry in self.entries()? {
            if remove(&entry.path)? {
                freed += entry.len;
            }
        }
        Ok(freed)
    }

    /// Evicts the least-recently-used images until total size is at most `max` bytes.
    /// Returns the number of bytes freed.
    pub(crate) fn trim(&self, max: u64) -> io::Result<u64> {
        let mut entries: Vec<_> = (self.entries()?.into_iter()).filter(|e| !e.temp).collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.used));
        let mut kept = 0;
        let mut freed = 0;
        for entry in entries {
            if kept + entry.len <= max {
                kept += entry.len;
            } else if remove(&entry.path)? {
                freed += entry.len;
            }
        }
        Ok(freed)
    }

    fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let dir = match fs::read_dir(&self.dir) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(entries),
            Err(e) => return Err(e),
        };
        for entry in dir {
            let entry = entry?;
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                // Entry was deleted concurrently.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if !metadata.is_file() {
                continue;
            }
            entries.push(Entry {
                temp: entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX),
                path: entry.path(),
                len: metadata.len(),
                used: metadata.modified()?,
            });
        }
        Ok(entries)
    }
}

struct Entry {
    path: PathBuf,
    len: u64,
    used: SystemTime,
    temp: bool,
}

/// Removes `path` if it exists and returns whether a file was removed.
fn remove(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::Duration;

    use super::*;

    fn image(bytes: &[u8]) -> RemoteImage {
        RemoteImage {
            mime_type: "image/png".into(),
            bytes: bytes.to_vec(),
        }
    }

    fn cache() -> (tempfile::TempDir, ImageCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = ImageCache::new(dir.path().join("remote-images"));
        assert_eq!(cache.size().unwrap(), 0, "nothing there yet");
        (dir, cache)
    }

    #[test]
    fn keeps_images_by_url_until_cleared() {
        let (_dir, cache) = cache();
        let url = "https://x.example/a.png";
        assert!(cache.get(url).unwrap().is_none());
        cache.put(url, &image(b"\n\npng")).unwrap();
        let got = cache.get(url).unwrap().unwrap();
        assert_eq!(
            (got.mime_type.as_str(), got.bytes.as_slice()),
            ("image/png", &b"\n\npng"[..])
        );
        assert!(cache.get("https://x.example/b.png").unwrap().is_none());
        assert!(
            cache.get("HTTPS://X.example/a.png").unwrap().is_some(),
            "normalized"
        );

        let size = cache.size().unwrap();
        assert_eq!(size, "image/png\n\n\npng".len() as u64);
        assert_eq!(cache.clear().unwrap(), size);
        assert_eq!(cache.size().unwrap(), 0);
        assert!(cache.get(url).unwrap().is_none());
    }

    #[test]
    fn drops_what_is_not_a_cached_image() {
        let (_dir, cache) = cache();
        let url = "https://x.example/a.png";
        cache.put(url, &image(b"")).unwrap();
        fs::write(cache.path(url), b"text/html\n<p>").unwrap();
        assert!(cache.get(url).unwrap().is_none());
        assert!(!cache.path(url).exists());
    }

    #[test]
    fn trims_the_images_used_longest_ago() {
        let (_dir, cache) = cache();
        let now = SystemTime::now();
        for (at, url) in ["a", "b", "c"].iter().enumerate() {
            cache.put(url, &image(&[0; 10])).unwrap();
            let file = File::options().write(true).open(cache.path(url)).unwrap();
            file.set_modified(now - Duration::from_secs(100 - at as u64))
                .unwrap();
        }
        // Reading "a" refreshes its timestamp to newest.
        assert!(cache.get("a").unwrap().is_some());
        let each = cache.size().unwrap() / 3;
        assert_eq!(cache.trim(2 * each).unwrap(), each);
        assert!(cache.get("b").unwrap().is_none());
        assert!(cache.get("a").unwrap().is_some());
        assert!(cache.get("c").unwrap().is_some());
    }
}

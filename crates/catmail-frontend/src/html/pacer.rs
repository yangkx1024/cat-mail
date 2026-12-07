//! Paces image responses sent to a web view.
//!
//! - WebKitGTK reads custom URL scheme responses in 8 KiB chunks, forcing the web process
//!   to re-decode and redraw an image on every chunk. Answering dozens of large photos at
//!   once stalls the web process and delays subsequent message loads.
//! - With a byte limit, the pacer keeps at most that many bytes in flight in request
//!   order and sends the next image when the page reports one finished loading.
//! - Web views that consume responses in one piece (such as macOS `WKURLSchemeHandler`)
//!   pass `None` to answer immediately.
//!
//! This stopgap remains until WebKitGTK increases its chunk size
//! (<https://bugs.webkit.org/show_bug.cgi?id=330624>). It lives in this crate so
//! [`BodyPages`](super::BodyPages) can cancel queued images as soon as the reader switches
//! pages.

use std::collections::VecDeque;

use catmail_core::html::Image;

/// Queues resolved image responses (`R`) and dispatches them within an optional byte limit.
/// Images are identified by `K`, which the page echoes back on load.
pub(super) struct Pacer<K, R> {
    /// Maximum in-flight bytes before holding back further images (one oversized image
    /// goes alone). `None` sends every image immediately.
    limit: Option<usize>,
    /// Ready images waiting in FIFO order.
    ready: VecDeque<(K, R, Image)>,
    /// Images currently in flight with their byte sizes.
    sending: Vec<(K, usize)>,
    /// Incremented as images finish loading; stalls while images are queued trigger
    /// [`unstick`](Self::unstick).
    progress: u64,
}

impl<K: PartialEq, R> Pacer<K, R> {
    pub fn new(limit: Option<usize>) -> Self {
        Self {
            limit,
            ready: VecDeque::new(),
            sending: Vec::new(),
            progress: 0,
        }
    }

    /// Enqueues a resolved `image` for `request` under key `key` (dispatched by
    /// [`send`](Self::send)).
    pub fn queue(&mut self, key: K, request: R, image: Image) {
        self.ready.push_back((key, request, image));
    }

    /// Drains and returns ready images while total in-flight bytes stay below the limit.
    pub fn send(&mut self) -> Vec<(R, Image)> {
        let Some(limit) = self.limit else {
            return self.ready.drain(..).map(|(_, r, i)| (r, i)).collect();
        };
        let mut on_way: usize = self.sending.iter().map(|(_, size)| size).sum();
        let mut answers = Vec::new();
        while on_way < limit {
            let Some((key, request, image)) = self.ready.pop_front() else {
                break;
            };
            let size = image.bytes().len();
            on_way += size;
            self.sending.push((key, size));
            answers.push((request, image));
        }
        answers
    }

    /// Marks `key` as loaded (or failed) and dispatches any queued images now within
    /// budget. An image displayed twice is sent once and triggers two notifications.
    pub fn loaded(&mut self, key: &K) -> Vec<(R, Image)> {
        if let Some(at) = self.sending.iter().position(|(sent, _)| sent == key) {
            self.sending.remove(at);
            self.progress += 1;
        }
        self.send()
    }

    pub fn progress(&self) -> u64 {
        self.progress
    }

    /// Returns `true` when ready images are waiting behind in-flight ones (always
    /// `false` if unlimited).
    pub fn holds_back(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Clears in-flight tracking and sends queued images if `progress` has not changed
    /// while images wait, preventing a missing load event from stalling the queue.
    pub fn unstick(&mut self, progress: u64) -> Vec<(R, Image)> {
        if self.progress != progress || !self.holds_back() {
            return Vec::new();
        }
        self.sending.clear();
        self.progress += 1;
        self.send()
    }

    /// Clears tracking for a page change and returns any unsent requests.
    pub fn clear(&mut self) -> Vec<R> {
        self.sending.clear();
        self.ready
            .drain(..)
            .map(|(_, request, _)| request)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 1 << 20;

    fn image(size: usize) -> Image {
        Image::new("image/jpeg", vec![0; size])
    }

    fn sent(answers: Vec<(u32, Image)>) -> Vec<u32> {
        answers.into_iter().map(|(request, _)| request).collect()
    }

    fn queued(limit: Option<usize>, sizes: &[usize]) -> Pacer<u32, u32> {
        let mut pacer = Pacer::new(limit);
        for (i, size) in (0..).zip(sizes) {
            pacer.queue(i, i, image(*size));
        }
        pacer
    }

    #[test]
    fn large_images_go_one_at_a_time_in_order() {
        let mut pacer = queued(Some(LIMIT), &[LIMIT, LIMIT, LIMIT]);
        assert_eq!(sent(pacer.send()), [0]);
        assert!(pacer.holds_back());
        // Not in flight: sends nothing.
        assert!(pacer.loaded(&1).is_empty());
        assert_eq!(sent(pacer.loaded(&0)), [1]);
        // Duplicate notification for the same key.
        assert!(pacer.loaded(&0).is_empty());
        assert_eq!(sent(pacer.loaded(&1)), [2]);
        assert!(!pacer.holds_back());
    }

    #[test]
    fn small_images_go_together() {
        let mut pacer = queued(Some(LIMIT), &[LIMIT / 4; 5]);
        assert_eq!(sent(pacer.send()), [0, 1, 2, 3]);
        assert_eq!(sent(pacer.loaded(&2)), [4]);
    }

    #[test]
    fn with_no_limit_every_image_goes_as_it_comes() {
        let mut pacer = queued(None, &[LIMIT, LIMIT, LIMIT]);
        assert_eq!(sent(pacer.send()), [0, 1, 2]);
        assert!(!pacer.holds_back());
    }

    #[test]
    fn images_held_back_go_once_nothing_has_come_for_long() {
        let mut pacer = queued(Some(LIMIT), &[LIMIT, LIMIT, LIMIT]);
        assert_eq!(sent(pacer.send()), [0]);
        let progress = pacer.progress();
        assert_eq!(sent(pacer.unstick(progress)), [1]);
        // Progress advanced since last check: queue is not stuck.
        let progress = pacer.progress();
        assert!(pacer.loaded(&1).len() == 1);
        assert!(pacer.unstick(progress).is_empty());
    }

    #[test]
    fn another_page_gives_back_what_wasnt_sent() {
        let mut pacer = queued(Some(LIMIT), &[LIMIT, LIMIT]);
        assert_eq!(sent(pacer.send()), [0]);
        assert_eq!(pacer.clear(), [1]);
        assert!(!pacer.holds_back());
        pacer.queue(7, 7, image(LIMIT));
        assert_eq!(sent(pacer.send()), [7]);
    }
}

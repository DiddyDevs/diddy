//! Asks the system to allow the camera, without holding a thread while the user makes up
//! their mind, and only once however many want to know.

// AVFoundation is Objective-C, whose calls are `unsafe`.
#![cfg_attr(any(target_os = "macos", target_os = "ios"), allow(unsafe_code))]

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

/// Takes the user's answer, from whatever thread the system gives it on.
pub(super) type Answer = Box<dyn FnOnce(bool) + Send>;

/// One question to the system at a time: whoever asks while it is up gets the same answer.
pub(super) struct Question(Mutex<Vec<oneshot::Sender<bool>>>);

impl Question {
    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn waiting(&self) -> MutexGuard<'_, Vec<oneshot::Sender<bool>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `put` shows the question, unless it is up already. Whoever gives up waiting leaves the
    /// others their answer.
    pub async fn ask(&'static self, put: impl FnOnce(Answer)) -> bool {
        let (tell, answer) = oneshot::channel();
        let first = {
            let mut waiting = self.waiting();
            waiting.push(tell);
            waiting.len() == 1
        };
        if first {
            put(Box::new(move |granted| {
                for tell in self.waiting().drain(..) {
                    let _ = tell.send(granted);
                }
            }));
        }
        answer.await.unwrap_or(false)
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn system(answer: Answer) {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeVideo};

    // SAFETY: a constant of AVFoundation.
    let Some(video) = (unsafe { AVMediaTypeVideo }) else {
        answer(false);
        return;
    };
    let answer = Mutex::new(Some(answer));
    let answered = RcBlock::new(move |granted: Bool| {
        let answer = answer.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(answer) = answer {
            answer(granted.as_bool());
        }
    });
    // SAFETY: AVFoundation copies the block and calls it on a thread of its own, which what
    // it holds allows.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// On a runtime of one thread: had asking held it, neither the heartbeat nor the answer
    /// would come.
    #[tokio::test]
    async fn two_who_ask_share_one_question_and_hold_no_thread() {
        static QUESTION: Question = Question::new();
        let asked: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let ask = || {
            let asked = asked.clone();
            tokio::spawn(QUESTION.ask(move |answer| asked.lock().unwrap().push(answer)))
        };
        let (first, second) = (ask(), ask());
        let heartbeat = tokio::spawn(async {
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
        });
        heartbeat.await.expect("heartbeat");
        assert!(!first.is_finished() && !second.is_finished());
        let mut answers = std::mem::take(&mut *asked.lock().unwrap());
        assert_eq!(answers.len(), 1);
        answers.remove(0)(true);
        assert!(first.await.expect("first"));
        assert!(second.await.expect("second"));
    }

    #[tokio::test]
    async fn one_who_gives_up_does_not_make_the_question_appear_twice() {
        static QUESTION: Question = Question::new();
        let asked: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let ask = || {
            let asked = asked.clone();
            tokio::spawn(QUESTION.ask(move |answer| asked.lock().unwrap().push(answer)))
        };
        let first = ask();
        tokio::task::yield_now().await;
        first.abort();
        let _ = first.await;
        let second = ask();
        tokio::task::yield_now().await;
        let mut answers = std::mem::take(&mut *asked.lock().unwrap());
        assert_eq!(answers.len(), 1);
        answers.remove(0)(false);
        assert!(!second.await.expect("second"));
        // Answered: the next one asks again.
        let third = ask();
        tokio::task::yield_now().await;
        assert_eq!(asked.lock().unwrap().len(), 1);
        third.abort();
    }
}

//! One writer owns Library/Sounds. A change during a write invalidates its result.
#[derive(Clone, Debug, Default)]
pub enum Batch<T> {
    #[default]
    Missing,
    Writing(u8),
    Changed,
    Ready(u8, T),
}

impl<T> Batch<T> {
    pub fn invalidate(&mut self) {
        *self = match self {
            Self::Writing(_) | Self::Changed => Self::Changed,
            _ => Self::Missing,
        };
    }

    /// Only the caller that gets true starts a writer.
    pub fn start(&mut self, volume: u8) -> bool {
        if matches!(self, Self::Writing(_) | Self::Changed) || self.ready(volume).is_some() {
            return false;
        }
        *self = Self::Writing(volume);
        true
    }

    /// A superseded write must be followed by another before delivering alerts.
    pub fn finish(&mut self, volume: u8, files: Option<T>) -> bool {
        let current = matches!(self, Self::Writing(v) if *v == volume);
        *self = match files {
            Some(files) if current => Self::Ready(volume, files),
            _ => Self::Missing,
        };
        current
    }

    pub fn ready(&self, volume: u8) -> Option<&T> {
        match self {
            Self::Ready(v, files) if *v == volume => Some(files),
            _ => None,
        }
    }
}

#[cfg(test)]
mod spec;

#[test]
fn failure_leaves_the_same_volume_retryable() {
    let mut batch = Batch::default();
    assert!(batch.start(40));
    assert!(batch.finish(40, None));
    assert!(batch.ready(40).is_none());
    assert!(batch.start(40));
    assert!(batch.finish(40, Some("published")));
    assert_eq!(batch.ready(40), Some(&"published"));
    assert!(!batch.start(40));
}

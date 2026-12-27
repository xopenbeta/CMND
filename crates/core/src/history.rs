/// Fixed-capacity ring buffer of samples, oldest to newest.
#[derive(Debug, Clone)]
pub struct History<T: Copy> {
    entries: Vec<T>,
    capacity: usize,
}

impl<T: Copy + Default> History<T> {
    pub fn new(capacity: usize) -> Self {
        History {
            entries: Vec::with_capacity(capacity),
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn push(&mut self, value: T) {
        if self.entries.len() == self.capacity {
            self.entries.remove(0);
        }
        self.entries.push(value);
    }

    pub fn latest(&self) -> Option<T> {
        self.entries.last().copied()
    }

    /// Iterates from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        self.entries.iter().copied()
    }

    pub fn as_slice(&self) -> &[T] {
        &self.entries
    }

    /// Removes all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<T: Copy + Default + PartialOrd> History<T> {
    pub fn max(&self) -> Option<T> {
        self.entries.iter().copied().fold(None, |acc, v| match acc {
            None => Some(v),
            Some(m) if v > m => Some(v),
            other => other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_keeps_latest_values() {
        let mut h: History<u32> = History::new(3);
        for v in 1..=5 {
            h.push(v);
        }
        assert_eq!(h.as_slice(), &[3, 4, 5]);
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn latest_tracks_last_push() {
        let mut h: History<i32> = History::new(4);
        assert_eq!(h.latest(), None);
        h.push(7);
        h.push(9);
        assert_eq!(h.latest(), Some(9));
    }

    #[test]
    fn max_finds_maximum() {
        let mut h: History<f64> = History::new(10);
        h.push(1.0);
        h.push(5.0);
        h.push(3.0);
        assert_eq!(h.max(), Some(5.0));
    }

    #[test]
    fn capacity_of_zero_is_clamped_to_one() {
        let mut h: History<u8> = History::new(0);
        h.push(1);
        h.push(2);
        assert_eq!(h.as_slice(), &[2]);
    }

    #[test]
    fn clear_empties_history() {
        let mut h: History<u8> = History::new(2);
        h.push(1);
        h.clear();
        assert!(h.is_empty());
        assert_eq!(h.latest(), None);
    }

    #[test]
    fn iter_is_oldest_to_newest() {
        let mut h: History<u8> = History::new(3);
        h.push(1);
        h.push(2);
        assert_eq!(h.iter().collect::<Vec<_>>(), vec![1, 2]);
    }
}

//! Room for so many at once, and for only some of them from one, so that one cannot take the places of all others.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub struct Places<K> {
    all: usize,
    of_one: usize,
    taken: Mutex<BTreeMap<K, usize>>,
}

/// Given back when it is dropped.
pub struct Place<K: Ord>(Arc<Places<K>>, K);

impl<K: Ord + Clone> Places<K> {
    pub fn new(all: usize, of_one: usize) -> Arc<Places<K>> {
        Arc::new(Places {
            all,
            of_one,
            taken: Mutex::default(),
        })
    }

    pub fn place(self: &Arc<Self>, of: K) -> Option<Place<K>> {
        let mut taken = self.taken.lock().unwrap();
        if taken.values().sum::<usize>() >= self.all
            || taken.get(&of).is_some_and(|n| *n >= self.of_one)
        {
            return None;
        }
        *taken.entry(of.clone()).or_default() += 1;
        Some(Place(self.clone(), of))
    }
}

impl<K: Ord> Drop for Place<K> {
    fn drop(&mut self) {
        let mut taken = self.0.taken.lock().unwrap();
        if let Some(n) = taken.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                taken.remove(&self.1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_cannot_take_the_places_of_all() {
        let all = Places::new(64, 16);
        let mut has: Vec<_> = (0..16).map(|_| all.place(1).unwrap()).collect();
        assert!(all.place(1).is_none());
        has.push(all.place(2).unwrap());
        // Given back, and free again.
        drop(has.remove(0));
        has.push(all.place(1).unwrap());
        assert!(all.place(1).is_none());
        let more = (3..100).flat_map(|n| [n; 16]);
        has.extend(more.map_while(|n| all.place(n)));
        assert_eq!(has.len(), 64);
        drop(has);
        assert!(all.taken.lock().unwrap().is_empty());
    }
}

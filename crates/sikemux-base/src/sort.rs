//! Type-erased stable slice sorting for cold paths.
//!
//! `slice::sort_by` and `slice::sort_by_key` stamp out driftsort (~4 KB) per
//! `(T, F)` pair. Sorting `usize` indices once via a dynamic comparator and
//! applying the resulting permutation keeps O(n log n) stability without
//! monomorphizing the sort implementation across every closure type.

use std::cmp::Ordering;

fn sort_indices(len: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&a, &b| cmp(a, b));
    order
}

fn apply_permutation<T>(slice: &mut [T], order: &mut [usize]) {
    for i in 0..order.len() {
        let Some(first) = order.get(i).copied() else {
            break;
        };
        if first == i {
            continue;
        }
        let mut cur = i;
        loop {
            let Some(target) = order.get(cur).copied() else {
                break;
            };
            if let Some(slot) = order.get_mut(cur) {
                *slot = cur;
            }
            if target == i {
                break;
            }
            slice.swap(cur, target);
            cur = target;
        }
    }
}

/// Stable sort matching `slice.sort_by(cmp)` with one shared index sort.
pub fn by<T>(slice: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    if slice.len() <= 1 {
        return;
    }
    let mut order = sort_indices(
        slice.len(),
        &mut |a, b| match (slice.get(a), slice.get(b)) {
            (Some(x), Some(y)) => cmp(x, y),
            _ => Ordering::Equal,
        },
    );
    apply_permutation(slice, &mut order);
}

/// Stable sort matching `slice.sort_by_key(key)` with one shared index sort.
pub fn by_key<T, K: Ord>(slice: &mut [T], mut key: impl FnMut(&T) -> K) {
    by(slice, |a, b| key(a).cmp(&key(b)));
}

/// Stable sort matching `slice.sort()` with one shared index sort.
pub fn ord<T: Ord>(slice: &mut [T]) {
    by(slice, Ord::cmp);
}

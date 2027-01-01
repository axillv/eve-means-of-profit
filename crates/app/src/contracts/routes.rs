//! The jumps between two solar systems by both routes, each pair looked up once.

use std::collections::BTreeMap;

use mop_sde::{RouteKind, StarMap};

/// The jumps of the two routes between two systems. A route that does not exist has no count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Route {
    /// Through high security systems only, both ends included.
    pub high: Option<u32>,
    pub shortest: Option<u32>,
}

impl Route {
    /// The count the page shows: by high security where there is such a route, else the shortest.
    pub fn jumps(self) -> Option<u32> {
        self.high.or(self.shortest)
    }
}

/// Both routes between two systems on the map; no count when the map does not know one of them.
pub fn between(map: &StarMap, from: u32, to: u32) -> Route {
    let jumps = |kind| map.jumps(from, to, kind).ok().flatten();
    Route {
        high: jumps(RouteKind::HighSecOnly),
        shortest: jumps(RouteKind::Shortest),
    }
}

/// The routes already counted, so that a redraw or a new minute counts none of them again.
#[derive(Debug, Default)]
pub struct Routes {
    counted: BTreeMap<(u32, u32), Route>,
}

impl Routes {
    /// The route from one system to another, from `count` the first time the pair is asked for.
    pub fn get(&mut self, from: u32, to: u32, count: impl FnOnce() -> Route) -> Route {
        *self.counted.entry((from, to)).or_insert_with(count)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn route(high: Option<u32>, shortest: u32) -> Route {
        Route {
            high,
            shortest: Some(shortest),
        }
    }

    #[test]
    fn high_security_is_shown_where_there_is_such_a_route() {
        assert_eq!(route(Some(12), 11).jumps(), Some(12));
        assert_eq!(route(None, 16).jumps(), Some(16));
        assert_eq!(route(Some(0), 0).jumps(), Some(0));
        assert_eq!(Route::default().jumps(), None);
    }

    #[test]
    fn a_pair_of_systems_is_counted_once() {
        let counts = Cell::new(0);
        let count = || {
            counts.set(counts.get() + 1);
            route(Some(12), 11)
        };
        let mut routes = Routes::default();
        for _ in 0..3 {
            assert_eq!(routes.get(1, 2, count), route(Some(12), 11));
        }
        assert_eq!(counts.get(), 1);
        routes.get(2, 1, count);
        assert_eq!(counts.get(), 2, "the way back is its own pair");
    }
}

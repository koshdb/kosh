//! Geometry for the cached schema. Each node points into the relationship list,
//! so opening a card and opening the same row always produce identical DDL.
use super::Diagram;
use std::collections::{HashMap, VecDeque};

pub(super) const WIDTH: f32 = 228.;
pub(super) const HEADER: f32 = 40.;
pub(super) const LINE: f32 = 21.;
const GAP: f32 = 80.;
const ROW_GAP: f32 = 32.;
const MAX_CARDS: usize = 24;
const MAX_FIELDS: usize = 8;
const MAX_EDGES: usize = 96;

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(super) struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    pub fn offset(self, x: f32, y: f32) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
        }
    }
}

pub(super) struct Index {
    pub tables: Vec<usize>,
    pub rows: Vec<Link>,
    adjacent: Vec<Vec<usize>>,
    search: Vec<String>,
}

#[derive(Clone, Copy)]
pub(super) struct Link {
    pub source: usize,
    pub target: Option<usize>,
}

impl Index {
    pub fn new(model: &Diagram) -> Self {
        let mut tables = vec![];
        let mut rows = Vec::with_capacity(model.len());
        let mut names = HashMap::new();
        for (row, pos) in model.positions.iter().enumerate() {
            if pos.key == 0 {
                let link = model.get(row).unwrap();
                // Never connect same-named objects from two different databases.
                let key = (pos.db, link.schema.name.as_str(), link.table.name.as_str());
                names
                    .entry(key)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(tables.len()));
                tables.push(row);
            }
            rows.push(Link {
                source: tables.len() - 1,
                target: None,
            });
        }
        let mut adjacent = vec![vec![]; tables.len()];
        for (row, link) in rows.iter_mut().enumerate() {
            let relation = model.get(row).unwrap();
            let Some(key) = relation.key else { continue };
            let identity = (
                model.positions[row].db,
                relation.target_schema(key),
                key.ref_table.as_str(),
            );
            link.target = names.get(&identity).copied().flatten();
            if let Some(target) = link.target {
                adjacent[link.source].push(row);
                if target != link.source {
                    adjacent[target].push(row);
                }
            }
        }
        let search = tables
            .iter()
            .map(|&row| model.get(row).unwrap().source_label().to_lowercase())
            .collect();
        Self {
            search,
            tables,
            rows,
            adjacent,
        }
    }

    pub fn start(
        &self,
        model: &Diagram,
        context: Option<&(uuid::Uuid, Option<String>, String)>,
    ) -> usize {
        if let Some((conn, schema, name)) = context
            && *conn == model.connection
            && let Some(&row) = self.tables.iter().find(|&&row| {
                let t = model.get(row).unwrap();
                t.table.name == *name && schema.as_deref().is_none_or(|s| s == t.schema.name)
            })
        {
            return row;
        }
        self.tables
            .iter()
            .copied()
            .find(|&r| self.rows[r].target.is_some())
            .unwrap_or(0)
    }

    pub fn matches(&self, search: &str) -> Vec<usize> {
        let query = search.trim().to_lowercase();
        self.tables
            .iter()
            .zip(&self.search)
            .filter_map(|(&row, label)| label.contains(&query).then_some(row))
            .collect()
    }

    pub fn next_key(&self, row: usize, reverse: bool) -> usize {
        let node = self.rows[row].source;
        let start = self.tables[node];
        let end = self
            .tables
            .get(node + 1)
            .copied()
            .unwrap_or(self.rows.len());
        match (reverse, row) {
            (true, r) if r == start => end - 1,
            (true, r) => r - 1,
            (_, r) if r + 1 == end => start,
            (_, r) => r + 1,
        }
    }
}

pub(super) struct Card {
    pub id: usize,
    pub origin: Pt,
    pub fields: Vec<usize>,
    pub hidden: usize,
}

impl Card {
    pub fn height(&self) -> f32 {
        HEADER
            + LINE
                * (self.fields.len() + usize::from(self.hidden > 0 || self.fields.is_empty()))
                    as f32
    }
    pub fn center(&self) -> Pt {
        self.origin.offset(WIDTH * 0.5, self.height() * 0.5)
    }
    pub fn anchor(&self, column: Option<usize>) -> f32 {
        let line = column
            .and_then(|i| self.fields.iter().position(|&n| n == i))
            .or_else(|| (self.hidden > 0).then_some(self.fields.len()));
        self.origin.y + line.map_or(HEADER * 0.5, |i| HEADER + LINE * (i as f32 + 0.5))
    }
}

pub(super) struct Edge {
    pub row: usize,
    from: usize,
    to: usize,
    source_column: Option<usize>,
    target_column: Option<usize>,
}

#[derive(Default)]
pub(super) struct Layout {
    pub cards: Vec<Card>,
    pub edges: Vec<Edge>,
    pub clipped: bool,
}

impl Layout {
    pub fn new(model: &Diagram, index: &Index, selected: usize) -> Self {
        if index.rows.is_empty() {
            return Self::default();
        }
        // Breadth first keeps the selected relationship and both incoming and
        // outgoing neighbours in view even in a catalog with thousands of rows.
        let start = index.rows[selected].source;
        let mut ids = vec![start];
        let mut layer = vec![0i32];
        let mut queue = VecDeque::from([0]);
        let mut used = HashMap::from([(start, 0)]);
        while let Some(n) = queue.pop_front() {
            let id = ids[n];
            let priority = (n == 0).then_some(selected);
            for &row in priority.iter().chain(&index.adjacent[id]) {
                if ids.len() == MAX_CARDS {
                    break;
                }
                let link = index.rows[row];
                let Some(target) = link.target else { continue };
                let (next, dir) = if id == link.source {
                    (target, 1)
                } else {
                    (link.source, -1)
                };
                if used.contains_key(&next) {
                    continue;
                }
                queue.push_back(ids.len());
                used.insert(next, ids.len());
                ids.push(next);
                layer.push(layer[n] + dir);
            }
        }

        // A schema without declared relationships is still useful. Show a
        // grid of siblings without inventing any links between them.
        if ids.len() == 1 && index.adjacent[start].is_empty() {
            let source = &model.positions[selected];
            for (id, &row) in index.tables.iter().enumerate() {
                let pos = &model.positions[row];
                if pos.db == source.db && pos.schema == source.schema && id != start {
                    used.insert(id, ids.len());
                    layer.push((ids.len() % 3) as i32);
                    ids.push(id);
                    if ids.len() == MAX_CARDS {
                        break;
                    }
                }
            }
        }

        let mut edge_rows = vec![];
        let mut clipped = false;
        let mut keys = vec![vec![]; ids.len()];
        for row in std::iter::once(selected).chain((0..index.rows.len()).filter(|&r| r != selected))
        {
            let link = index.rows[row];
            let Some(target) = link.target else { continue };
            let (Some(&from), Some(&to)) = (used.get(&link.source), used.get(&target)) else {
                continue;
            };
            if edge_rows.len() == MAX_EDGES {
                clipped = true;
                break;
            }
            let rel = model.get(row).unwrap();
            let fk = rel.key.unwrap();
            let dest = model.get(index.tables[target]).unwrap();
            let src = rel.table.columns.iter().position(|c| c.name == fk.column);
            let dst = dest
                .table
                .columns
                .iter()
                .position(|c| c.name == fk.ref_column);
            keys[from].extend(src);
            keys[to].extend(dst);
            edge_rows.push(Edge {
                row,
                from,
                to,
                source_column: src,
                target_column: dst,
            });
        }

        let mut stacks = HashMap::new();
        let mut cards = vec![];
        for (slot, id) in ids.into_iter().enumerate() {
            let table = model.get(index.tables[id]).unwrap().table;
            // Relationship endpoints take priority, followed by primary keys.
            let mut fields = vec![];
            let pk = table
                .columns
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.is_primary_key.then_some(i));
            for i in keys[slot]
                .iter()
                .copied()
                .chain(pk)
                .chain(0..table.columns.len())
            {
                if !fields.contains(&i) {
                    fields.push(i)
                }
                if fields.len() == MAX_FIELDS {
                    break;
                }
            }
            fields.sort_unstable();
            let mut card = Card {
                id,
                origin: Pt {
                    x: layer[slot] as f32 * (WIDTH + GAP),
                    y: 0.,
                },
                hidden: table.columns.len() - fields.len(),
                fields,
            };
            // Grow each column outward from its first card so even a table
            // with hundreds of references starts alongside its selected key.
            let (top, bottom) = stacks.entry(layer[slot]).or_insert((0f32, 0f32));
            if *top == 0. && *bottom == 0. {
                *top = -card.height() * 0.5;
                *bottom = -*top;
                card.origin.y = *top;
            } else if *bottom <= -*top {
                card.origin.y = *bottom + ROW_GAP;
                *bottom = card.origin.y + card.height();
            } else {
                *top -= ROW_GAP + card.height();
                card.origin.y = *top;
            }
            cards.push(card);
        }
        Self {
            cards,
            edges: edge_rows,
            clipped,
        }
    }

    // Prioritize the selected endpoints without rebuilding the diagram.
    // A self-reference may need both columns on the same card.
    pub fn reveal_endpoints(&mut self, row: usize) -> bool {
        let Some(edge) = self.edges.iter().find(|e| e.row == row) else {
            return false;
        };
        for (slot, column) in [
            (edge.from, edge.source_column),
            (edge.to, edge.target_column),
        ] {
            let Some(column) = column else { continue };
            let fields = &mut self.cards[slot].fields;
            if !fields.contains(&column)
                && let Some(old) = fields.iter_mut().rev().find(|field| {
                    !(slot == edge.from && Some(**field) == edge.source_column
                        || slot == edge.to && Some(**field) == edge.target_column)
                })
            {
                *old = column;
                fields.sort_unstable();
            }
        }
        true
    }

    pub fn route(&self, edge: &Edge) -> [Pt; 4] {
        let source = &self.cards[edge.from];
        let dest = &self.cards[edge.to];
        let same_column = (dest.origin.x - source.origin.x).abs() < WIDTH + 22.;
        let right = source.origin.x <= dest.origin.x || same_column;
        let a = Pt {
            x: source.origin.x + if right { WIDTH } else { 0. },
            y: source.anchor(edge.source_column),
        };
        let mut b = Pt {
            x: dest.origin.x + if right && !same_column { 0. } else { WIDTH },
            y: dest.anchor(edge.target_column),
        };
        // A recursive relation can have the same anchor twice (e.g. when
        // columns are absent from the cache). Leave a visible return loop.
        if edge.from == edge.to && a.y == b.y {
            b.y += 7.;
        }
        let bend = if same_column {
            a.x.max(b.x) + 24.
        } else {
            (a.x + b.x) * 0.5
        };
        [a, Pt { x: bend, y: a.y }, Pt { x: bend, y: b.y }, b]
    }

    pub fn fit(&self, viewport: Pt) -> Camera {
        let Some(first) = self.cards.first() else {
            return Camera::default();
        };
        let mut min = first.origin;
        let mut max = min;
        for card in &self.cards {
            min.x = min.x.min(card.origin.x);
            min.y = min.y.min(card.origin.y);
            max.x = max.x.max(card.origin.x + WIDTH);
            max.y = max.y.max(card.origin.y + card.height());
        }
        let scale = ((viewport.x - 72.) / (max.x - min.x))
            .min((viewport.y - 40.) / (max.y - min.y))
            .clamp(0.05, 1.);
        Camera {
            center: Pt {
                x: (min.x + max.x) * 0.5,
                y: (min.y + max.y) * 0.5,
            },
            scale,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub center: Pt,
    pub scale: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center: Pt::default(),
            scale: 1.,
        }
    }
}
impl Camera {
    pub fn project(self, p: Pt, viewport: Pt) -> Pt {
        Pt {
            x: (p.x - self.center.x) * self.scale + viewport.x * 0.5,
            y: (p.y - self.center.y) * self.scale + viewport.y * 0.5,
        }
    }
    pub fn zoom(&mut self, ratio: f32, anchor: Pt, viewport: Pt) {
        let next = (self.scale * ratio).clamp(0.05, 2.25);
        let shift = 1. / self.scale - 1. / next;
        self.center = self.center.offset(
            (anchor.x - viewport.x * 0.5) * shift,
            (anchor.y - viewport.y * 0.5) * shift,
        );
        self.scale = next;
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;

    #[test]
    fn hidden_relationship_reveals_both_columns_in_place() {
        let mut map = Layout {
            cards: vec![Card {
                id: 0,
                origin: Pt { x: 127., y: 37. },
                fields: (0..8).collect(),
                hidden: 2,
            }],
            edges: vec![Edge {
                row: 12,
                from: 0,
                to: 0,
                source_column: Some(9),
                target_column: Some(8),
            }],
            clipped: false,
        };
        assert!(map.reveal_endpoints(12));
        assert_eq!(map.cards[0].fields, [0, 1, 2, 3, 4, 5, 8, 9]);
        assert_eq!(map.cards[0].origin.x, 127.);
        assert!(!map.reveal_endpoints(99));
    }
}

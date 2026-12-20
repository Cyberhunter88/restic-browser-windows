//! Zustand der Dateitabelle ohne Zeichenlogik: Sortierung, Auswahl (Strg, Umschalt, Pfeiltasten,
//! Alles) und Zusammenfassung. Rein und damit testbar; die Zeichnung steht in `file_table.rs`.

use restic_core::models::{BackupNode, format_bytes};
use restic_core::repository::format_count;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Kind,
    Size,
    Modified,
}

#[derive(Debug)]
pub struct TableModel {
    /// Anzeigereihenfolge: Index in die Knotenliste der Sitzung.
    order: Vec<usize>,
    selected: Vec<bool>,
    /// Anzahl gesetzter Einträge in `selected`; erspart das Zählen in jedem Bild.
    selected_count: usize,
    anchor: usize,
    cursor: usize,
    sort: SortColumn,
    ascending: bool,
    selection_version: u64,
}

impl Default for TableModel {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            selected: Vec::new(),
            selected_count: 0,
            anchor: 0,
            cursor: 0,
            sort: SortColumn::Name,
            ascending: true,
            selection_version: 0,
        }
    }
}

impl TableModel {
    pub fn sort_column(&self) -> SortColumn {
        self.sort
    }

    pub fn is_ascending(&self) -> bool {
        self.ascending
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Wird bei jeder Änderung der Auswahl größer; die Oberfläche cacht damit die Zusammenfassung.
    pub fn selection_version(&self) -> u64 {
        self.selection_version
    }

    /// Index in die Knotenliste für eine Anzeigezeile.
    pub fn node_index(&self, row: usize) -> usize {
        self.order[row]
    }

    pub fn is_row_selected(&self, row: usize) -> bool {
        self.selected[self.order[row]]
    }

    pub fn cursor_row(&self) -> usize {
        self.cursor
    }

    /// Übernimmt eine neue Knotenliste: die Auswahl wird zurückgesetzt, die Sortierung bleibt.
    pub fn rebuild(&mut self, nodes: &[BackupNode]) {
        self.order = (0..nodes.len()).collect();
        self.selected = vec![false; nodes.len()];
        self.selected_count = 0;
        self.anchor = 0;
        self.cursor = 0;
        self.selection_version += 1;
        self.resort(nodes);
    }

    /// Klick auf eine Kopfzeile: gleiche Spalte kehrt die Richtung um, neue Spalte sortiert aufsteigend.
    pub fn toggle_sort(&mut self, column: SortColumn, nodes: &[BackupNode]) {
        self.ascending = if self.sort == column {
            !self.ascending
        } else {
            true
        };
        self.sort = column;
        self.resort(nodes);
    }

    /// Übernimmt nur neu angehängte Knoten (`nodes` beginnt mit der bisherigen Liste): Sie werden
    /// sortiert eingefügt, Auswahl und Cursor bleiben erhalten. Das Ergebnis entspricht einem
    /// vollständigen [`Self::rebuild`] mit anschließender Sortierung, kostet aber nur einen
    /// linearen Durchlauf statt einer Neusortierung aller Zeilen.
    pub fn append(&mut self, nodes: &[BackupNode]) {
        let start = self.selected.len();
        if nodes.len() <= start {
            return;
        }
        let (column, ascending) = (self.sort, self.ascending);
        let mut added: Vec<usize> = (start..nodes.len()).collect();
        added.sort_by(|&a, &b| compare(nodes, column, ascending, a, b));
        let cursor_node = self.order.get(self.cursor).copied();
        let anchor_node = self.order.get(self.anchor).copied();
        let existing = std::mem::take(&mut self.order);
        let mut merged = Vec::with_capacity(existing.len() + added.len());
        let (mut old, mut new) = (existing.into_iter().peekable(), added.into_iter().peekable());
        while let (Some(&a), Some(&b)) = (old.peek(), new.peek()) {
            if compare(nodes, column, ascending, b, a) == std::cmp::Ordering::Less {
                merged.push(b);
                new.next();
            } else {
                merged.push(a);
                old.next();
            }
        }
        merged.extend(old);
        merged.extend(new);
        self.order = merged;
        self.selected.resize(nodes.len(), false);
        let row_of = |node: Option<usize>, order: &[usize]| {
            node.and_then(|n| order.iter().position(|&i| i == n)).unwrap_or(0)
        };
        self.cursor = row_of(cursor_node, &self.order);
        self.anchor = row_of(anchor_node, &self.order);
    }

    fn resort(&mut self, nodes: &[BackupNode]) {
        let (column, ascending) = (self.sort, self.ascending);
        // Ausgewählte Knoten bleiben beim Umsortieren ausgewählt (Auswahl hängt am Knoten, nicht an der Zeile).
        match column {
            // Kleingeschriebene Namen nur einmal je Knoten erzeugen; die Reihenfolge entspricht `compare`.
            SortColumn::Name => self.order.sort_by_cached_key(|&i| {
                (
                    std::cmp::Reverse(nodes[i].is_directory()),
                    NameKey(nodes[i].display_name().to_lowercase(), ascending),
                    i,
                )
            }),
            _ => self
                .order
                .sort_by(|&a, &b| compare(nodes, column, ascending, a, b)),
        }
        self.anchor = 0;
        self.cursor = 0;
    }

    /// Klick auf eine Anzeigezeile mit Umschalttasten.
    pub fn click(&mut self, row: usize, ctrl: bool, shift: bool) {
        if row >= self.order.len() {
            return;
        }
        if shift {
            self.select_range(self.anchor, row, ctrl);
        } else if ctrl {
            let node = self.order[row];
            self.selected[node] = !self.selected[node];
            if self.selected[node] {
                self.selected_count += 1;
            } else {
                self.selected_count -= 1;
            }
            self.anchor = row;
        } else {
            self.select_range(row, row, false);
            self.anchor = row;
        }
        self.cursor = row;
        self.selection_version += 1;
    }

    /// Pfeiltasten: Cursor bewegen, mit Umschalttaste die Auswahl erweitern.
    pub fn move_cursor(&mut self, delta: i64, extend: bool) {
        if self.order.is_empty() {
            return;
        }
        let target = (self.cursor as i64 + delta).clamp(0, self.order.len() as i64 - 1) as usize;
        if extend {
            self.select_range(self.anchor, target, false);
        } else {
            self.select_range(target, target, false);
            self.anchor = target;
        }
        self.cursor = target;
        self.selection_version += 1;
    }

    /// Setzt den Cursor auf eine Zeile (Pos1, Ende, Sprung beim Tippen); zu große Werte meinen die letzte Zeile.
    pub fn move_cursor_to(&mut self, row: usize, extend: bool) {
        if self.order.is_empty() {
            return;
        }
        let target = row.min(self.order.len() - 1);
        self.move_cursor(target as i64 - self.cursor as i64, extend);
    }

    /// Erste Anzeigezeile ab `start` (umlaufend), deren Name mit `prefix` beginnt, ohne Beachtung der Schreibweise.
    pub fn find_prefix(&self, nodes: &[BackupNode], prefix: &str, start: usize) -> Option<usize> {
        let prefix = prefix.to_lowercase();
        let len = self.order.len();
        (0..len).map(|offset| (start + offset) % len).find(|&row| {
            nodes
                .get(self.order[row])
                .is_some_and(|node| node.display_name().to_lowercase().starts_with(&prefix))
        })
    }

    pub fn select_all(&mut self) {
        self.selected.iter_mut().for_each(|s| *s = true);
        self.selected_count = self.selected.len();
        self.selection_version += 1;
    }

    pub fn clear_selection(&mut self) {
        self.selected.iter_mut().for_each(|s| *s = false);
        self.selected_count = 0;
        self.selection_version += 1;
    }

    fn select_range(&mut self, from: usize, to: usize, keep_others: bool) {
        let (low, high) = (from.min(to), from.max(to));
        if !keep_others {
            self.selected.iter_mut().for_each(|s| *s = false);
            self.selected_count = 0;
        }
        for row in low..=high {
            let node = self.order[row];
            if !self.selected[node] {
                self.selected[node] = true;
                self.selected_count += 1;
            }
        }
    }

    /// Indizes der ausgewählten Knoten in Anzeigereihenfolge.
    pub fn selected_nodes(&self) -> Vec<usize> {
        self.order.iter().copied().filter(|&i| self.selected[i]).collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected_count
    }

    pub fn summary(&self, nodes: &[BackupNode]) -> String {
        let selected: Vec<&BackupNode> = self
            .selected
            .iter()
            .enumerate()
            .filter(|(_, s)| **s)
            .map(|(i, _)| &nodes[i])
            .collect();
        if selected.is_empty() {
            return "Nichts ausgewählt".to_string();
        }
        let folders = selected.iter().filter(|n| n.is_directory()).count();
        let bytes: i64 = selected
            .iter()
            .filter(|n| !n.is_directory())
            .map(|n| n.size)
            .sum();
        format!(
            "{} Element(e) ausgewählt ({} Ordner, {})",
            format_count(selected.len()),
            format_count(folders),
            format_bytes(bytes)
        )
    }
}

/// Reihenfolge zweier Knoten: Ordner zuerst, danach die Spalte in der gewählten Richtung, bei
/// Gleichstand der Index in der Knotenliste.
fn compare(
    nodes: &[BackupNode],
    column: SortColumn,
    ascending: bool,
    a: usize,
    b: usize,
) -> std::cmp::Ordering {
    let (left, right) = (&nodes[a], &nodes[b]);
    let ordering = match column {
        // Zeichenweise kleingeschrieben vergleichen: gleiche Reihenfolge wie bei `to_lowercase`,
        // aber ohne neue Zeichenketten.
        SortColumn::Name => left
            .display_name()
            .chars()
            .flat_map(char::to_lowercase)
            .cmp(right.display_name().chars().flat_map(char::to_lowercase)),
        SortColumn::Kind => left.type_text().cmp(right.type_text()),
        SortColumn::Size => left.size.cmp(&right.size),
        SortColumn::Modified => left.modified.cmp(&right.modified),
    };
    right
        .is_directory()
        .cmp(&left.is_directory())
        .then(if ascending { ordering } else { ordering.reverse() })
        // Gleichstand: Reihenfolge der Knotenliste, damit Sortieren und Einsortieren übereinstimmen.
        .then(a.cmp(&b))
}

/// Sortierschlüssel für Namen, der die Richtung berücksichtigt (cached-key-Sortierung kennt keine Umkehr).
#[derive(PartialEq, Eq)]
struct NameKey(String, bool);

impl PartialOrd for NameKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NameKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let ordering = self.0.cmp(&other.0);
        if self.1 { ordering } else { ordering.reverse() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, is_dir: bool, size: i64) -> BackupNode {
        BackupNode {
            name: name.into(),
            path: format!("/{name}"),
            node_type: if is_dir { "dir" } else { "file" }.into(),
            size,
            ..BackupNode::default()
        }
    }

    fn model(nodes: &[BackupNode]) -> TableModel {
        let mut model = TableModel::default();
        model.rebuild(nodes);
        model
    }

    fn names(model: &TableModel, nodes: &[BackupNode]) -> Vec<String> {
        (0..model.len())
            .map(|row| nodes[model.node_index(row)].name.clone())
            .collect()
    }

    fn sample() -> Vec<BackupNode> {
        vec![
            node("zeta.txt", false, 5),
            node("Alpha.txt", false, 50),
            node("docs", true, 0),
            node("beta", true, 0),
            node("mitte.bin", false, 10),
        ]
    }

    #[test]
    fn folders_come_first_and_names_sort_case_insensitively() {
        let nodes = sample();
        let model = model(&nodes);
        assert_eq!(
            names(&model, &nodes),
            ["beta", "docs", "Alpha.txt", "mitte.bin", "zeta.txt"]
        );
    }

    #[test]
    fn toggling_the_same_column_reverses_but_folders_stay_first() {
        let nodes = sample();
        let mut model = model(&nodes);
        model.toggle_sort(SortColumn::Name, &nodes);
        assert!(!model.is_ascending());
        assert_eq!(
            names(&model, &nodes),
            ["docs", "beta", "zeta.txt", "mitte.bin", "Alpha.txt"]
        );
        model.toggle_sort(SortColumn::Size, &nodes);
        assert!(model.is_ascending(), "neue Spalte sortiert aufsteigend");
        assert_eq!(names(&model, &nodes)[2..], ["zeta.txt", "mitte.bin", "Alpha.txt"]);
        model.toggle_sort(SortColumn::Size, &nodes);
        assert_eq!(names(&model, &nodes)[2..], ["Alpha.txt", "mitte.bin", "zeta.txt"]);
    }

    #[test]
    fn plain_click_selects_one_row_ctrl_toggles_shift_selects_ranges() {
        let nodes = sample();
        let mut model = model(&nodes);
        model.click(1, false, false);
        assert_eq!(model.selected_count(), 1);
        model.click(3, true, false);
        assert_eq!(model.selected_count(), 2);
        model.click(3, true, false);
        assert_eq!(model.selected_count(), 1, "Strg schaltet um");
        model.click(4, false, true);
        assert_eq!(
            model.selected_count(),
            2,
            "Bereich vom Anker (Zeile 3) bis Zeile 4"
        );
    }

    #[test]
    fn shift_range_with_ctrl_keeps_other_selections() {
        let nodes = sample();
        let mut model = model(&nodes);
        model.click(0, false, false);
        model.click(3, true, false);
        model.click(4, true, true);
        assert_eq!(model.selected_nodes().len(), 3);
    }

    #[test]
    fn cursor_keys_move_and_extend() {
        let nodes = sample();
        let mut model = model(&nodes);
        model.click(1, false, false);
        model.move_cursor(1, false);
        assert_eq!((model.selected_count(), model.cursor_row()), (1, 2));
        model.move_cursor(2, true);
        assert_eq!(model.selected_count(), 3, "Anker Zeile 2 bis Zeile 4");
        model.move_cursor(-100, false);
        assert_eq!((model.cursor_row(), model.selected_count()), (0, 1));
        model.move_cursor(100, false);
        assert_eq!(model.cursor_row(), 4);
    }

    #[test]
    fn cursor_jumps_to_rows_and_to_names_by_prefix() {
        let nodes = sample();
        let mut model = model(&nodes);
        // Anzeige: beta, docs, Alpha.txt, mitte.bin, zeta.txt
        model.move_cursor_to(usize::MAX, false);
        assert_eq!((model.cursor_row(), model.selected_count()), (4, 1));
        model.move_cursor_to(0, true);
        assert_eq!((model.cursor_row(), model.selected_count()), (0, 5));
        assert_eq!(model.find_prefix(&nodes, "ALP", 0), Some(2));
        assert_eq!(model.find_prefix(&nodes, "b", 1), Some(0), "Suche läuft um");
        assert_eq!(model.find_prefix(&nodes, "x", 0), None);
        assert_eq!(TableModel::default().find_prefix(&[], "a", 3), None);
    }

    #[test]
    fn selection_follows_the_node_when_sorting() {
        let nodes = sample();
        let mut model = model(&nodes);
        let row = (0..model.len())
            .find(|&r| nodes[model.node_index(r)].name == "mitte.bin")
            .unwrap();
        model.click(row, false, false);
        model.toggle_sort(SortColumn::Size, &nodes);
        let selected = model.selected_nodes();
        assert_eq!(selected.len(), 1);
        assert_eq!(nodes[selected[0]].name, "mitte.bin");
    }

    #[test]
    fn select_all_clear_and_summary() {
        let nodes = sample();
        let mut model = model(&nodes);
        assert_eq!(model.summary(&nodes), "Nichts ausgewählt");
        model.select_all();
        assert_eq!(model.selected_count(), 5);
        assert_eq!(model.summary(&nodes), "5 Element(e) ausgewählt (2 Ordner, 65 B)");
        let version = model.selection_version();
        model.clear_selection();
        assert!(model.selection_version() > version);
        assert_eq!(model.selected_count(), 0);
    }

    #[test]
    fn rebuild_resets_the_selection_but_keeps_the_sort() {
        let nodes = sample();
        let mut model = model(&nodes);
        model.toggle_sort(SortColumn::Size, &nodes);
        model.select_all();
        model.rebuild(&nodes);
        assert_eq!(model.selected_count(), 0);
        assert_eq!(model.sort_column(), SortColumn::Size);
    }

    #[test]
    fn out_of_range_clicks_and_empty_lists_are_safe() {
        let mut model = TableModel::default();
        model.click(3, false, false);
        model.move_cursor(1, true);
        model.select_all();
        assert!(model.is_empty() && model.selected_nodes().is_empty());
    }

    #[test]
    fn hundred_thousand_rows_select_and_sort_quickly() {
        let nodes: Vec<BackupNode> = (0..100_000)
            .map(|i| node(&format!("Datei {i}"), i % 25 == 0, i))
            .collect();
        let started = std::time::Instant::now();
        let mut model = model(&nodes);
        model.select_all();
        model.toggle_sort(SortColumn::Size, &nodes);
        model.click(99_999, false, true);
        println!("METRIK Tabellenmodell 100k: {} ms", started.elapsed().as_millis());
        assert_eq!(model.len(), 100_000);
    }

    #[test]
    fn appending_matches_a_full_rebuild_and_keeps_the_selection() {
        let mut nodes = sample();
        nodes.push(node("Beta", true, 0));
        nodes.push(node("alpha.txt", false, 50));
        nodes.push(node("Ärger.txt", false, 7));
        let columns = [
            SortColumn::Name,
            SortColumn::Kind,
            SortColumn::Size,
            SortColumn::Modified,
        ];
        for column in columns {
            for descending in [false, true] {
                let mut appended = model(&nodes[..3]);
                let mut rebuilt = model(&nodes);
                for (model, list) in [(&mut appended, &nodes[..3]), (&mut rebuilt, &nodes[..])] {
                    if column != SortColumn::Name {
                        model.toggle_sort(column, list);
                    }
                    if descending {
                        model.toggle_sort(column, list);
                    }
                }
                appended.click(1, false, false);
                let chosen = appended.node_index(1);
                appended.append(&nodes[..5]);
                appended.append(&nodes);
                rebuilt.rebuild(&nodes);
                assert_eq!(
                    names(&appended, &nodes),
                    names(&rebuilt, &nodes),
                    "{column:?} {descending}"
                );
                assert_eq!(appended.selected_nodes(), [chosen]);
                assert_eq!(appended.node_index(appended.cursor_row()), chosen);
            }
        }
    }

    #[test]
    fn appending_in_batches_is_fast() {
        let nodes: Vec<BackupNode> = (0..50_000)
            .map(|i| node(&format!("Datei {i}"), i % 25 == 0, i))
            .collect();
        let started = std::time::Instant::now();
        let mut model = TableModel::default();
        for end in (256..=nodes.len()).step_by(256).chain([nodes.len()]) {
            model.append(&nodes[..end]);
        }
        println!(
            "METRIK Tabellenmodell 50k angehängt: {} ms",
            started.elapsed().as_millis()
        );
        assert_eq!(model.len(), 50_000);
        assert_eq!(names(&model, &nodes), names(&self::model(&nodes), &nodes));
    }
}

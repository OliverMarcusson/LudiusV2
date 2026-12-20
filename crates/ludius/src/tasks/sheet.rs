//! Outcome checks on an Excel table (total row, sort, AutoFilter) and on an Office file opened read-only.
//! Pure functions over the workbook read before the task and after it: the baseline says why a task cannot
//! start (a reason means abandon), the check tells this task's result from what was already there.
use std::collections::{BTreeMap, BTreeSet};

use crate::guestfile::{Sheet, cell_ref, column};
use crate::template::casefold;

/// The table a sheet task works on: a header row from A1 rightwards and the data rows directly below it.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub headers: Vec<String>,
    /// Row 2.. in order; every row has `headers.len()` cells ("" for an empty cell).
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn last_row(&self) -> u32 {
        self.rows.len() as u32 + 1
    }

    /// The 0-based column whose header is `name` (case-insensitive), when exactly one is.
    pub fn column(&self, name: &str) -> Result<usize, String> {
        let hits: Vec<usize> = self
            .headers
            .iter()
            .enumerate()
            .filter(|(_, h)| casefold(h.trim()) == casefold(name.trim()))
            .map(|(i, _)| i)
            .collect();
        match hits.as_slice() {
            [i] => Ok(*i),
            [] => Err(format!(
                "no column headed {name:?} (headers {:?})",
                self.headers
            )),
            _ => Err(format!("more than one column headed {name:?}")),
        }
    }

    fn keys(&self, col: usize) -> Vec<&str> {
        self.rows.iter().map(|r| r[col].as_str()).collect()
    }
}

/// Read the table; a reason when the sheet is not one plain table from A1 (formulas, gaps, stray cells).
pub fn table(s: &Sheet) -> Result<Table, String> {
    if !s.formulas.is_empty() {
        return Err("the sheet has formulas, not a plain table".into());
    }
    let mut grid: BTreeMap<u32, BTreeMap<usize, String>> = BTreeMap::new();
    for (r, v) in &s.cells {
        let (c, row) = cell_ref(r).ok_or_else(|| format!("cell reference {r:?} unreadable"))?;
        grid.entry(row).or_default().insert(c, v.clone());
    }
    let header = grid.get(&1).ok_or("no header row in row 1")?;
    let width = (0..).take_while(|c| header.contains_key(c)).count();
    if width == 0 {
        return Err("no header in A1".into());
    }
    let last = *grid.keys().last().unwrap_or(&1);
    let mut rows = Vec::new();
    for row in 2..=last {
        let cells = grid
            .get(&row)
            .ok_or_else(|| format!("row {row} is empty inside the table"))?;
        if cells.keys().any(|c| *c >= width) {
            return Err(format!("row {row} has cells right of the table"));
        }
        rows.push(
            (0..width)
                .map(|c| cells.get(&c).cloned().unwrap_or_default())
                .collect(),
        );
    }
    if header.len() != width {
        return Err("the header row has a gap".into());
    }
    if rows.len() < 2 {
        return Err("fewer than two data rows".into());
    }
    Ok(Table {
        headers: (0..width).map(|c| header[&c].clone()).collect(),
        rows,
    })
}

fn number(v: &str) -> Option<f64> {
    v.trim().parse::<f64>().ok().filter(|x| x.is_finite())
}

fn same_value(a: &str, b: &str) -> bool {
    match (number(a), number(b)) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => casefold(a.trim()) == casefold(b.trim()),
    }
}

fn same_cells(a: &BTreeMap<String, String>, b: &BTreeMap<String, String>) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.get(k).is_some_and(|w| same_value(v, w)))
}

/// Derived values for the subgoals (cell references, formula text), or why the task cannot start.
pub type Prepared = Result<Vec<(String, String)>, String>;

pub fn total_prepare(before: &Sheet, header: &str, label: &str) -> Prepared {
    let t = table(before)?;
    let c = t.column(header)?;
    if c == 0 {
        return Err(format!("{header:?} is column A, where the label goes"));
    }
    if t.keys(c).iter().any(|v| number(v).is_none()) {
        return Err(format!("column {header:?} is not all numbers"));
    }
    let lf = casefold(label);
    if t.keys(0)
        .iter()
        .any(|a| casefold(a) != lf && casefold(a).starts_with(&lf))
    {
        return Err(format!(
            "Excel would complete {label:?} to a longer value in column A"
        ));
    }
    let (col, n) = (column(c), t.last_row());
    let formula = format!("=SUM({col}2:{col}{n})");
    Ok(vec![
        ("label_cell".into(), format!("A{}", n + 1)),
        ("total_cell".into(), format!("{col}{}", n + 1)),
        ("formula".into(), formula.clone()),
        ("formula_enter".into(), format!("{formula}\n")),
    ])
}

/// The table is unchanged and the row below it holds the label and a SUM over the column, with its total.
pub fn total_ok(before: &Sheet, after: &Sheet, header: &str, label: &str) -> bool {
    let Ok(t) = table(before) else { return false };
    let Ok(c) = t.column(header) else {
        return false;
    };
    let (col, n) = (column(c), t.last_row());
    let (label_cell, total_cell) = (format!("A{}", n + 1), format!("{col}{}", n + 1));
    let sum: f64 = t.keys(c).iter().filter_map(|v| number(v)).sum();
    let mut want = before.cells.clone();
    want.insert(label_cell, label.to_string());
    want.insert(total_cell.clone(), format!("{sum}"));
    let formula = |f: &str| {
        f.trim()
            .trim_start_matches('=')
            .replace(['$', ' '], "")
            .to_uppercase()
    };
    let formulas_ok = after.formulas.len() == 1
        && after
            .formulas
            .get(&total_cell)
            .is_some_and(|f| formula(f) == format!("SUM({col}2:{col}{n})"));
    formulas_ok && same_cells(&want, &after.cells)
}

fn sort_key(v: &str) -> (u8, f64, String) {
    match number(v) {
        Some(x) => (0, x, String::new()),
        None => (1, 0.0, casefold(v.trim())),
    }
}

fn in_order(keys: &[&str], descending: bool) -> bool {
    keys.windows(2).all(|w| {
        let (a, b) = (sort_key(w[0]), sort_key(w[1]));
        let o = a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
        if descending {
            o != std::cmp::Ordering::Less
        } else {
            o != std::cmp::Ordering::Greater
        }
    })
}

pub fn descending(order: &str) -> Option<bool> {
    match order {
        "ascending" => Some(false),
        "descending" => Some(true),
        _ => None,
    }
}

pub fn sorted_prepare(before: &Sheet, header: &str, order: &str) -> Prepared {
    let t = table(before)?;
    let c = t.column(header)?;
    let desc =
        descending(order).ok_or_else(|| format!("order {order:?}: ascending or descending"))?;
    let keys = t.keys(c);
    // Excel's word sort skips hyphens and apostrophes; only plain keys are checked.
    if keys.iter().any(|k| {
        k.is_empty()
            || (number(k).is_none() && !k.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == ' '))
    }) {
        return Err(format!(
            "column {header:?} has empty cells or punctuation, its sort order is not checked"
        ));
    }
    if in_order(&keys, desc) {
        return Err(format!("the table is already sorted by {header:?} {order}"));
    }
    Ok(vec![("sort_cell".into(), format!("{}2", column(c)))])
}

/// Same header, same rows (whole), now in order by the column.
pub fn sorted_ok(before: &Sheet, after: &Sheet, header: &str, order: &str) -> bool {
    let (Ok(b), Ok(a), Some(desc)) = (table(before), table(after), descending(order)) else {
        return false;
    };
    let Ok(c) = a.column(header) else {
        return false;
    };
    let fold = |rows: &[Vec<String>]| {
        let mut v: Vec<Vec<String>> = rows
            .iter()
            .map(|r| r.iter().map(|x| casefold(x.trim())).collect())
            .collect();
        v.sort();
        v
    };
    a.headers == b.headers
        && fold(&a.rows) == fold(&b.rows)
        && in_order(&a.keys(c), desc)
        && after.hidden_rows.is_empty()
}

pub fn filtered_prepare(before: &Sheet, header: &str, value: &str) -> Prepared {
    if before.filter.is_some() {
        return Err("the sheet already has an AutoFilter".into());
    }
    let t = table(before)?;
    let c = t.column(header)?;
    let vf = casefold(value.trim());
    let keys: Vec<String> = t.keys(c).iter().map(|k| casefold(k.trim())).collect();
    let hits = keys.iter().filter(|k| **k == vf).count();
    if hits == 0 || hits == keys.len() {
        return Err(format!(
            "{value:?} is in {} of the {} rows of {header:?}; filtering would show nothing new",
            hits,
            keys.len()
        ));
    }
    if keys.iter().any(|k| *k != vf && k.contains(&vf)) {
        return Err(format!(
            "another value in {header:?} contains {value:?}; the filter search would show it too"
        ));
    }
    Ok(vec![("filter_cell".into(), format!("{}1", column(c)))])
}

/// The cells are unchanged; an AutoFilter over the table shows only `value` in the column and hides every other row.
pub fn filtered_ok(before: &Sheet, after: &Sheet, header: &str, value: &str) -> bool {
    let Ok(t) = table(before) else { return false };
    let Ok(c) = t.column(header) else {
        return false;
    };
    let Some(f) = &after.filter else { return false };
    let Some((start, end)) = f.range.split_once(':') else {
        return false;
    };
    let (Some((0, 1)), Some((end_col, end_row))) = (cell_ref(start), cell_ref(end)) else {
        return false;
    };
    if end_col + 1 != t.headers.len()
        || end_row < t.last_row()
        || !after.formulas.is_empty()
        || !same_cells(&before.cells, &after.cells)
    {
        return false;
    }
    let vf = casefold(value.trim());
    let shown: BTreeSet<String> = f
        .columns
        .get(&(c as u32))
        .into_iter()
        .flatten()
        .map(|v| casefold(v.trim().trim_matches('*')))
        .collect();
    if f.columns.len() != 1 || shown != BTreeSet::from([vf.clone()]) {
        return false;
    }
    t.rows
        .iter()
        .enumerate()
        .all(|(i, r)| after.hidden_rows.contains(&(i as u32 + 2)) == (casefold(r[c].trim()) != vf))
}

/// Office owner ("lock") files a open document may create next to itself: Word shortens long names by one
/// or two leading characters, Excel and PowerPoint keep the whole name.
pub fn owner_files(rel: &str) -> Vec<String> {
    let (dir, name) = rel.rsplit_once('\\').unwrap_or(("", rel));
    let mut out: Vec<String> = Vec::new();
    for skip in 0..=2 {
        let rest: String = name.chars().skip(skip).collect();
        let p = if dir.is_empty() {
            format!("~${rest}")
        } else {
            format!("{dir}\\~${rest}")
        };
        if !rest.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guestfile::AutoFilter;

    fn sheet(rows: &str) -> Sheet {
        Sheet {
            cells: crate::guestfile::grid_cells(rows),
            ..Default::default()
        }
    }

    const T: &str = "item\tcount\npens\t12\npads\t3\nclips\t5";

    #[test]
    fn table_reads_a_plain_grid_and_refuses_gaps() {
        let t = table(&sheet(T)).unwrap();
        assert_eq!(t.headers, ["item", "count"]);
        assert_eq!(t.last_row(), 4);
        assert!(table(&sheet("item\tcount\npens\t12\n\t\nclips\t5")).is_err());
        assert!(table(&sheet("item\tcount\npens\t12\t9\npads\t3")).is_err());
        let mut f = sheet(T);
        f.formulas.insert("B5".into(), "SUM(B2:B4)".into());
        assert!(table(&f).is_err());
    }

    #[test]
    fn total_needs_the_label_the_sum_and_nothing_else() {
        let before = sheet(T);
        let derived = total_prepare(&before, "Count", "Total").unwrap();
        assert!(derived.contains(&("formula".into(), "=SUM(B2:B4)".into())));
        assert!(derived.contains(&("total_cell".into(), "B5".into())));
        let mut after = sheet(&format!("{T}\nTotal\t20"));
        assert!(
            !total_ok(&before, &after, "count", "Total"),
            "a typed 20 is not a formula"
        );
        after.formulas.insert("B5".into(), "SUM(B2:B4)".into());
        assert!(total_ok(&before, &after, "count", "Total"));
        after.cells.insert("B5".into(), "19".into());
        assert!(
            !total_ok(&before, &after, "count", "Total"),
            "wrong cached total"
        );
        assert!(total_prepare(&before, "item", "Total").is_err());
        assert!(
            total_prepare(&sheet("item\tcount\npens\tmany\npads\t3"), "count", "Total").is_err()
        );
        assert!(
            total_prepare(
                &sheet("item\tcount\nTotals so far\t1\npads\t3"),
                "count",
                "Total"
            )
            .is_err(),
            "autocomplete"
        );
    }

    #[test]
    fn sort_keeps_rows_whole_and_orders_them() {
        let before = sheet(T);
        assert_eq!(
            sorted_prepare(&before, "item", "ascending").unwrap(),
            [("sort_cell".to_string(), "A2".to_string())]
        );
        assert!(sorted_ok(
            &before,
            &sheet("item\tcount\nclips\t5\npads\t3\npens\t12"),
            "item",
            "ascending"
        ));
        assert!(
            !sorted_ok(
                &before,
                &sheet("item\tcount\nclips\t12\npads\t3\npens\t5"),
                "item",
                "ascending"
            ),
            "only one column sorted"
        );
        assert!(sorted_ok(
            &before,
            &sheet("item\tcount\npens\t12\nclips\t5\npads\t3"),
            "count",
            "descending"
        ));
        assert!(!sorted_ok(&before, &before, "item", "ascending"));
        assert!(
            sorted_prepare(&sheet("item\tcount\na\t1\nb\t2"), "item", "ascending").is_err(),
            "already sorted"
        );
        assert!(
            sorted_prepare(&sheet("item\tcount\nco-op\t1\nab\t2"), "item", "ascending").is_err(),
            "punctuation"
        );
    }

    #[test]
    fn filter_shows_only_the_value() {
        let before = sheet("item\tcount\npens\t12\npads\t3\npens\t5");
        assert!(filtered_prepare(&before, "item", "pens").is_ok());
        assert!(
            filtered_prepare(&before, "item", "pen").is_err(),
            "substring of another value"
        );
        assert!(
            filtered_prepare(&before, "item", "clips").is_err(),
            "not there"
        );
        let mut after = before.clone();
        after.filter = Some(AutoFilter {
            range: "A1:B4".into(),
            columns: BTreeMap::from([(0, vec!["pens".into()])]),
        });
        assert!(
            !filtered_ok(&before, &after, "item", "pens"),
            "row 3 not hidden"
        );
        after.hidden_rows.insert(3);
        assert!(filtered_ok(&before, &after, "item", "pens"));
        after.cells.insert("B2".into(), "13".into());
        assert!(
            !filtered_ok(&before, &after, "item", "pens"),
            "a cell changed"
        );
        let mut pre = before.clone();
        pre.filter = Some(AutoFilter::default());
        assert!(filtered_prepare(&pre, "item", "pens").is_err());
    }

    #[test]
    fn owner_file_names() {
        assert_eq!(
            owner_files(r"Documents\budget notes.docx"),
            [
                r"Documents\~$budget notes.docx",
                r"Documents\~$udget notes.docx",
                r"Documents\~$dget notes.docx"
            ]
        );
    }
}

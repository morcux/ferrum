//! Tables: CSV/TSV text and spreadsheets (xlsx, xls, xlsb, ods), read-only.
//! - click / arrows select a cell (its full text is in the bar below), a second
//!   click the row; ⌘C copies
//! - spreadsheets have a tab for every visible sheet
//! - shows values as stored: number formats such as `%` or a currency don't apply

use std::path::Path;
use std::sync::Arc;

use calamine::{Data, ExcelDateTime, Reader as _, SheetType, SheetVisible};
use csv::StringRecord;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::EditorState;
use gpui_component::table::{Column, ColumnFixed, DataTable, TableDelegate, TableState};
use gpui_component::{FocusableExt as _, Sizable as _, Size};

use crate::ui::wb;

/// Bigger CSV files open as a read-only table, without an editor.
pub const MAX_EDITABLE: u64 = 10 * 1024 * 1024;
/// Cells longer than this are cut in the grid (the bar shows more).
const CELL_CHARS: usize = 300;

/// One table. Rows can be shorter than `cols`.
#[derive(Default)]
pub struct Sheet {
    pub name: String,
    /// CSV: the first line. Spreadsheets have A, B, C… instead.
    pub header: Option<StringRecord>,
    pub rows: Vec<StringRecord>,
    pub cols: usize,
    /// Why the sheet can't be shown.
    pub error: Option<String>,
}

impl Sheet {
    fn new(name: String, header: Option<StringRecord>, rows: Vec<StringRecord>) -> Self {
        let cols = rows.iter().chain(&header).map(|r| r.len()).max();
        Self {
            name,
            header,
            rows,
            cols: cols.unwrap_or(0),
            error: None,
        }
    }

    fn cell(&self, row: usize, col: usize) -> &str {
        self.rows.get(row).and_then(|r| r.get(col)).unwrap_or("")
    }

    fn title(&self, col: usize) -> String {
        match self.header.as_ref().map(|h| h.get(col).unwrap_or("")) {
            Some(name) if !name.trim().is_empty() => one_line(name),
            _ => column_letters(col),
        }
    }

    /// Room for the longest of the first rows, within reason.
    fn width(&self, col: usize) -> f32 {
        let longest = self
            .rows
            .iter()
            .take(200)
            .map(|r| r.get(col).unwrap_or("").chars().take(60).count())
            .chain([self.title(col).chars().take(60).count()])
            .max()
            .unwrap_or(0);
        (longest as f32 * 7.5 + 22.).clamp(56., 380.)
    }

    fn same_columns(&self, other: &Self) -> bool {
        self.cols == other.cols && self.header == other.header && self.name == other.name
    }
}

pub fn is_csv(path: &Path) -> bool {
    super::extension(path).is_some_and(|e| matches!(e.as_str(), "csv" | "tsv" | "tab"))
}

/// A, B, …, Z, AA, AB, …
fn column_letters(mut col: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (col % 26) as u8);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    out.iter().rev().map(|b| *b as char).collect()
}

fn one_line(text: &str) -> String {
    text.chars()
        .take(CELL_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Files come with `,`, `;` (Excel in many locales), tabs or `|`: the one that
/// splits the first lines into the same number of columns.
fn sniff_delimiter(text: &str) -> u8 {
    let mut end = text.len().min(16 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let sample = &text[..end];
    let score = |d: u8| {
        let mut counts = Vec::new();
        for row in reader(sample, d).into_records().take(20).flatten() {
            counts.push(row.len());
        }
        // the last line may be cut in the middle
        if end < text.len() {
            counts.pop();
        }
        let first = counts.first().copied().unwrap_or(1);
        if first < 2 {
            return (0, 0);
        }
        let same = counts.iter().filter(|n| **n == first).count();
        (same * 100 / counts.len(), first)
    };
    let mut best = (b',', score(b','));
    for d in *b";\t|" {
        let s = score(d);
        if s > best.1 {
            best = (d, s);
        }
    }
    best.0
}

fn reader(text: &str, delimiter: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(false)
        .from_reader(text.as_bytes())
}

pub fn parse_csv(text: &str, path: &Path) -> Sheet {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Excel's own hint on the first line
    let (hint, text) = match text.split_once('\n') {
        Some((l, rest)) if l.len() < 8 && l.trim_end().len() == 5 && l.starts_with("sep=") => {
            (l.as_bytes().get(4).copied(), rest)
        }
        _ => (None, text),
    };
    let tabs = super::extension(path).is_some_and(|e| e != "csv");
    let delimiter = match hint {
        Some(d) => d,
        None if tabs => b'\t',
        None => sniff_delimiter(text),
    };
    let mut rows: Vec<_> = reader(text, delimiter).into_records().flatten().collect();
    let header = (!rows.is_empty()).then(|| rows.remove(0));
    Sheet::new(String::new(), header, rows)
}

/// CSV in whatever encoding it was saved.
pub fn read_csv(path: &Path) -> Result<Sheet, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(parse_csv(&decode(&bytes), path))
}

fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode(bytes).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Deny);
    encoding.decode(bytes).0.into_owned()
}

/// Every visible sheet of a spreadsheet.
pub fn read_workbook(path: &Path) -> Result<Vec<Sheet>, String> {
    let mut book = calamine::open_workbook_auto(path).map_err(|e| e.to_string())?;
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet && s.visible == SheetVisible::Visible)
        .map(|s| s.name.clone())
        .collect();
    if names.is_empty() {
        return Err("The file has no visible sheets.".into());
    }
    Ok(names
        .into_iter()
        .map(|name| match book.worksheet_range(&name) {
            Ok(range) => {
                // the range starts at the first used cell: keep Excel's own
                // row numbers and column letters
                let (top, left) = range.start().unwrap_or((0, 0));
                let mut rows = vec![StringRecord::new(); top as usize];
                rows.extend(range.rows().map(|row| {
                    let used = row.iter().rposition(|c| *c != Data::Empty);
                    let mut out = StringRecord::new();
                    if let Some(last) = used {
                        (0..left).for_each(|_| out.push_field(""));
                        row[..=last].iter().for_each(|c| out.push_field(&show(c)));
                    }
                    out
                }));
                Sheet::new(name, None, rows)
            }
            Err(e) => Sheet {
                name,
                error: Some(e.to_string()),
                ..Default::default()
            },
        })
        .collect())
}

fn show(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => show_float(*f),
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Data::DateTime(d) => show_date(d),
        Data::DateTimeIso(s) => s.replacen('T', " ", 1),
        Data::DurationIso(s) => s.clone(),
        Data::Error(e) => e.to_string(),
    }
}

/// Excel keeps 15 digits: 0.1 + 0.2 is 0.3 there.
fn show_float(f: f64) -> String {
    let rounded: f64 = format!("{f:.14e}").parse().unwrap_or(f);
    if rounded != 0. && !(1e-9..1e21).contains(&rounded.abs()) {
        format!("{rounded:e}")
    } else {
        rounded.to_string()
    }
}

fn show_date(d: &ExcelDateTime) -> String {
    let days = d.as_f64();
    if d.is_duration() {
        let secs = (days * 86400.).round() as i64;
        let (sign, secs) = (if secs < 0 { "-" } else { "" }, secs.abs());
        return format!(
            "{sign}{}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        );
    }
    let (y, mo, da, h, mi, s, _) = d.to_ymd_hms_milli();
    let date = format!("{y:04}-{mo:02}-{da:02}");
    let time = match s {
        0 => format!("{h:02}:{mi:02}"),
        _ => format!("{h:02}:{mi:02}:{s:02}"),
    };
    if (0. ..1.).contains(&days) {
        time
    } else if (h, mi, s) == (0, 0, 0) {
        date
    } else {
        format!("{date} {time}")
    }
}

fn is_number(text: &str) -> bool {
    let t = text.trim();
    t.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
        && t.replace(',', ".").parse::<f64>().is_ok()
}

struct Grid(Arc<Sheet>);

impl TableDelegate for Grid {
    /// The first column has the row numbers.
    fn columns_count(&self, _: &App) -> usize {
        self.0.cols + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.0.rows.len()
    }

    fn column(&self, ix: usize, _: &App) -> Column {
        let mut column = if ix == 0 {
            let digits = self.0.rows.len().to_string().len() as f32;
            let mut c = Column::new("#", "");
            c.width = px((digits * 7.5 + 20.).max(40.));
            c.fixed = Some(ColumnFixed::Left);
            c.resizable = false;
            c.selectable = false;
            c
        } else {
            let mut c = Column::new(ix.to_string(), self.0.title(ix - 1));
            c.width = px(self.0.width(ix - 1));
            c
        };
        column.movable = false;
        column
    }

    fn render_th(
        &mut self,
        ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let name = if ix == 0 {
            String::new()
        } else {
            self.0.title(ix - 1)
        };
        div().w_full().truncate().child(name)
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let cell = div().w_full().truncate();
        if col == 0 {
            return cell
                .text_right()
                .text_color(wb(cx, "editorLineNumber.foreground"))
                .child((row + 1).to_string());
        }
        let text = self.0.cell(row, col - 1);
        cell.when(is_number(text), |d| d.text_right())
            .child(one_line(text))
    }

    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        match col {
            0 => (row + 1).to_string(),
            _ => self.0.cell(row, col - 1).to_string(),
        }
    }
}

pub struct TableView {
    sheets: Vec<Arc<Sheet>>,
    active: usize,
    table: Entity<TableState<Grid>>,
    /// CSV open in an editor: follows its text.
    source: Option<Source>,
}

struct Source {
    editor: Entity<EditorState>,
    path: std::path::PathBuf,
    shown: SharedString,
    /// The editor changed since `shown` was read.
    stale: bool,
    _sub: Subscription,
}

impl TableView {
    pub fn new(sheets: Vec<Sheet>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sheets: Vec<_> = sheets.into_iter().map(Arc::new).collect();
        let first = sheets.first().cloned().unwrap_or_default();
        let table = cx.new(|cx| {
            TableState::new(Grid(first), window, cx)
                .cell_selectable(true)
                .row_header(false)
                .col_selectable(false)
                .col_movable(false)
                .sortable(false)
        });
        // the arrows need a cell to start from
        table.update(cx, select_first);
        // the selected cell is in the bar
        cx.observe(&table, |_, _, cx| cx.notify()).detach();
        Self {
            sheets,
            active: 0,
            table,
            source: None,
        }
    }

    /// Follows the CSV text in `editor`, unsaved edits included.
    pub fn for_editor(
        path: &Path,
        editor: Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = editor.read(cx).value();
        let mut this = Self::new(vec![parse_csv(&shown, path)], window, cx);
        let sub = cx.observe(&editor, |this, _, cx| {
            if let Some(s) = &mut this.source {
                s.stale = true;
                cx.notify();
            }
        });
        this.source = Some(Source {
            editor,
            path: path.to_path_buf(),
            shown,
            stale: false,
            _sub: sub,
        });
        this
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.table.read(cx).focus_handle(cx)
    }

    /// New content of the same file: the sheet and the scroll position stay.
    pub fn set_sheets(&mut self, sheets: Vec<Sheet>, cx: &mut Context<Self>) {
        let name = self.sheets.get(self.active).map(|s| s.name.clone());
        self.sheets = sheets.into_iter().map(Arc::new).collect();
        let ix = self
            .sheets
            .iter()
            .position(|s| Some(&s.name) == name.as_ref());
        self.show_sheet(ix.unwrap_or(0), cx);
    }

    fn show_sheet(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix;
        let sheet = self.sheets.get(ix).cloned().unwrap_or_default();
        self.table.update(cx, |t, cx| {
            let same = t.delegate().0.same_columns(&sheet);
            let other = t.delegate().0.name != sheet.name;
            if other
                || t.selected_cell()
                    .is_some_and(|(r, c)| r >= sheet.rows.len() || c > sheet.cols)
                || t.selected_row().is_some_and(|r| r >= sheet.rows.len())
            {
                t.clear_selection(cx);
            }
            let has_rows = !sheet.rows.is_empty() && sheet.cols > 0;
            t.delegate_mut().0 = sheet;
            // keeps the widths set by hand while the text is edited
            if !same {
                t.refresh(cx);
            }
            if t.selected_cell().is_none() && t.selected_row().is_none() {
                select_first(t, cx);
            }
            if other && has_rows {
                t.scroll_to_row(0, cx);
                t.scroll_to_col(1, cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    fn follow_editor(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.source.as_mut().filter(|s| s.stale) else {
            return;
        };
        s.stale = false;
        let text = s.editor.read(cx).value();
        if text != s.shown {
            let sheet = parse_csv(&text, &s.path);
            s.shown = text;
            self.set_sheets(vec![sheet], cx);
        }
    }

    fn copy(&self, cx: &mut App) -> bool {
        let table = self.table.read(cx);
        let sheet = &table.delegate().0;
        let text = if let Some((row, col)) = table.selected_cell().filter(|c| c.1 > 0) {
            sheet.cell(row, col - 1).to_string()
        } else if let Some(row) = table.selected_row().and_then(|r| sheet.rows.get(r)) {
            row.iter().collect::<Vec<_>>().join("\t")
        } else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// "1 200 rows × 8 columns", or the selected cell.
    fn status(&self, cx: &App) -> (String, String) {
        let table = self.table.read(cx);
        let sheet = &table.delegate().0;
        let selected = match table.selected_cell() {
            Some((row, col)) if col > 0 => {
                let place = match &sheet.header {
                    Some(_) => format!("{}, row {}", sheet.title(col - 1), row + 1),
                    None => format!("{}{}", column_letters(col - 1), row + 1),
                };
                format!("{place}:  {}", one_line(sheet.cell(row, col - 1)))
            }
            _ => String::new(),
        };
        let size = format!("{} rows × {} columns", sheet.rows.len(), sheet.cols);
        (selected, size)
    }
}

fn select_first(table: &mut TableState<Grid>, cx: &mut Context<TableState<Grid>>) {
    let sheet = &table.delegate().0;
    if !sheet.rows.is_empty() && sheet.cols > 0 {
        table.set_selected_cell(0, 1, cx);
    }
}

impl Render for TableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_editor(cx);
        let secondary = wb(cx, "descriptionForeground");
        let fg = wb(cx, "foreground");
        let on_bg = wb(cx, "list.activeSelectionBackground");
        let on_fg = wb(cx, "list.activeSelectionForeground");
        let border = wb(cx, "editorGroup.border").opacity(0.5);
        let sheet = self.table.read(cx).delegate().0.clone();
        let message = match &sheet.error {
            Some(e) => Some(format!("This sheet can't be shown: {e}")),
            None if sheet.rows.is_empty() && sheet.header.is_none() => Some("Empty".to_string()),
            None => None,
        };
        let (selected, size) = self.status(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(wb(cx, "editor.background"))
            .text_color(wb(cx, "editor.foreground"))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let k = &ev.keystroke;
                if k.modifiers.secondary(cx) && !k.modifiers.shift && k.key == "c" && this.copy(cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(match message {
                Some(m) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(secondary)
                    .child(m),
                None => div().flex_1().min_h_0().text_size(px(13.)).child(
                    DataTable::new(&self.table)
                        .with_size(Size::Small)
                        .bordered(false)
                        // the selected cell shows where the keys go
                        .focus_ring(false),
                ),
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .px(px(10.))
                    .border_t_1()
                    .border_color(border)
                    .text_size(px(12.))
                    .text_color(secondary)
                    .when(self.sheets.len() > 1, |d| {
                        d.child(
                            div()
                                .id("sheets")
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .overflow_x_scroll()
                                .children(self.sheets.iter().enumerate().map(|(ix, s)| {
                                    let on = ix == self.active;
                                    div()
                                        .id(ix)
                                        .flex_none()
                                        .px(px(8.))
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .when(on, |d| d.bg(on_bg).text_color(on_fg))
                                        .when(!on, |d| d.hover(move |s| s.text_color(fg)))
                                        .child(s.name.clone())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.show_sheet(ix, cx);
                                            let h = this.focus_handle(cx);
                                            window.focus(&h, cx);
                                        }))
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(fg)
                            .child(selected),
                    )
                    .child(div().flex_none().child(size)),
            )
    }
}

#[cfg(test)]
pub mod tests {
    use super::{Path, column_letters, is_number, parse_csv, read_csv, read_workbook, show_float};

    #[test]
    fn letters() {
        let l: Vec<_> = [0, 25, 26, 51, 701, 702, 16383].map(column_letters).into();
        assert_eq!(l, ["A", "Z", "AA", "AZ", "ZZ", "AAA", "XFD"]);
    }

    #[test]
    fn numbers() {
        assert_eq!(show_float(0.1 + 0.2), "0.3");
        assert_eq!(show_float(42.), "42");
        assert_eq!(show_float(1e300), "1e300");
        assert!(is_number("-1,5") && !is_number("nan") && !is_number("12 kg"));
    }

    #[test]
    fn csv_text() {
        let p = Path::new("a.csv");
        let s = parse_csv("\u{feff}name;price\n\"a;b\nc\";1,5\nshort\n", p);
        assert_eq!((s.rows.len(), s.cols), (2, 2));
        assert_eq!(s.title(1), "price");
        assert_eq!(s.cell(0, 0), "a;b\nc");
        assert_eq!(s.cell(1, 1), "");
        assert_eq!(parse_csv("a,b;c\n1,2;3\n4,5;6\n", p).cols, 2);
        assert_eq!(parse_csv("sep=|\na|b,c\n", p).cell(0, 0), "");
        assert_eq!(parse_csv("sep=|\na|b,c\n", p).title(1), "b,c");
        assert_eq!(parse_csv("a,b\tc\n", Path::new("a.tsv")).cols, 2);
        assert_eq!(parse_csv("", p).cols, 0);
    }

    #[test]
    fn csv_encodings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.csv");
        let text = "назва,місто\nквиток на концерт,Київ\nзворотній дзвінок,Львів\n";
        std::fs::write(&p, encoding_rs::WINDOWS_1251.encode(text).0).unwrap();
        assert_eq!(read_csv(&p).unwrap().cell(0, 1), "Київ");
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        std::fs::write(&p, utf16).unwrap();
        assert_eq!(read_csv(&p).unwrap().cell(1, 1), "Львів");
    }

    /// Two sheets: a table starting at B2, and a hidden one.
    pub fn sample_xlsx() -> Vec<u8> {
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        crate::doc::office::tests::zipped(&[
            (
                "[Content_Types].xml",
                "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>"
                    .into(),
            ),
            (
                "_rels/.rels",
                format!(
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rId1\" Type=\"{rel}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
                ),
            ),
            (
                "xl/workbook.xml",
                format!(
                    "<workbook xmlns=\"{main}\" xmlns:r=\"{rel}\"><sheets>\
                 <sheet name=\"Продажі\" sheetId=\"1\" r:id=\"rId1\"/>\
                 <sheet name=\"Secret\" sheetId=\"2\" state=\"hidden\" r:id=\"rId2\"/></sheets></workbook>"
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                format!(
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rId1\" Type=\"{rel}/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
                 <Relationship Id=\"rId2\" Type=\"{rel}/worksheet\" Target=\"worksheets/sheet2.xml\"/>\
                 <Relationship Id=\"rId3\" Type=\"{rel}/styles\" Target=\"styles.xml\"/></Relationships>"
                ),
            ),
            (
                "xl/styles.xml",
                format!(
                    "<styleSheet xmlns=\"{main}\"><cellXfs count=\"2\"><xf numFmtId=\"0\"/>\
                 <xf numFmtId=\"14\" applyNumberFormat=\"1\"/></cellXfs></styleSheet>"
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    "<worksheet xmlns=\"{main}\"><sheetData>\
                 <row r=\"2\"><c r=\"B2\" t=\"inlineStr\"><is><t>Дата</t></is></c>\
                 <c r=\"C2\" t=\"inlineStr\"><is><t>Сума</t></is></c></row>\
                 <row r=\"3\"><c r=\"B3\" s=\"1\"><v>45292</v></c><c r=\"C3\"><v>1250.5</v></c></row>\
                 </sheetData></worksheet>"
                ),
            ),
            (
                "xl/worksheets/sheet2.xml",
                format!("<worksheet xmlns=\"{main}\"><sheetData/></worksheet>"),
            ),
        ])
    }

    #[test]
    fn spreadsheet() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.xlsx");
        std::fs::write(&p, sample_xlsx()).unwrap();
        let sheets = read_workbook(&p).unwrap();
        assert_eq!(sheets.len(), 1);
        let s = &sheets[0];
        assert_eq!((s.name.as_str(), s.rows.len(), s.cols), ("Продажі", 3, 3));
        assert_eq!(s.cell(1, 1), "Дата");
        assert_eq!((s.cell(2, 1), s.cell(2, 2)), ("2024-01-01", "1250.5"));
        assert_eq!(s.title(2), "C");
        std::fs::write(&p, b"not a workbook").unwrap();
        assert!(read_workbook(&p).is_err());
    }
}

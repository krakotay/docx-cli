use memchr::memchr;
use quick_xml::events::{BytesCData, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use zip::CompressionMethod;
use zip::read::ZipArchive;
use zip::write::{SimpleFileOptions, ZipWriter};

const DEFAULT_WORD_INDEX: usize = 1000;
const DOC_XML_PATH: &str = "word/document.xml";

fn main() {
    let mut exit_code = 0;
    if let Err(e) = real_main() {
        eprintln!("error: {e}");
        exit_code = 1;
    }
    std::process::exit(exit_code);
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse()?;

    if args.word_index == 0 {
        return Err("--word must be >= 1".into());
    }
    if args.compression_level > 9 {
        return Err("--compression-level must be 0..=9".into());
    }

    let in_path = &args.input;
    let out_path = &args.output;

    let tmp_out = tmp_path_for(out_path);
    if tmp_out.exists() {
        fs::remove_file(&tmp_out).ok();
    }

    let in_file = File::open(in_path)?;
    let mut zip_in = ZipArchive::new(in_file)?;

    let out_file = File::create(&tmp_out)?;
    let mut zip_out = ZipWriter::new(out_file);

    let options = make_zip_options(args.compression_level);

    let mut modified = false;

    for i in 0..zip_in.len() {
        let mut entry = zip_in.by_index(i)?;
        let name = entry.name().to_string();

        if entry.is_dir() {
            zip_out.add_directory(name, options)?;
            continue;
        }

        zip_out.start_file(name.clone(), options)?;

        if name == DOC_XML_PATH {
            let mut reader = BufReader::new(&mut entry);
            let mut sink = ZipWriteAdapter {
                inner: &mut zip_out,
            };

            let did = transform_document_xml(&mut reader, &mut sink, args.word_index)?;
            modified = did;
        } else {
            io::copy(&mut entry, &mut zip_out)?;
        }
    }

    zip_out.finish()?;

    if !modified {
        fs::remove_file(&tmp_out).ok();
        return Err(format!(
            "target word #{} not found in {} (no changes written)",
            args.word_index, DOC_XML_PATH
        )
        .into());
    }

    if out_path.exists() {
        fs::remove_file(out_path).ok();
    }
    fs::rename(&tmp_out, out_path)?;

    Ok(())
}

fn write_run_whole_bold<W: Write>(
    writer: &mut Writer<W>,
    run: &RunNode,
    wp_prefix: Option<&[u8]>,
) -> Result<(), Box<dyn std::error::Error>> {
    writer.write_event(Event::Start(run.start.clone()))?;

    let bold_rpr = make_bold_rpr(run.rpr.as_ref(), wp_prefix)?;
    for e in bold_rpr {
        writer.write_event(e)?;
    }

    for ch in &run.children {
        match ch {
            RunChild::Opaque(evts) => {
                for e in evts {
                    writer.write_event(e.clone())?;
                }
            }
            RunChild::Text(tn) => {
                writer.write_event(Event::Start(tn.start.clone()))?;
                for e in &tn.content_events {
                    writer.write_event(e.clone())?;
                }
                writer.write_event(Event::End(tn.end.clone()))?;
            }
        }
    }

    writer.write_event(Event::End(run.end.clone()))?;
    Ok(())
}

struct ZipWriteAdapter<'a, W: Write> {
    inner: &'a mut W,
}
impl<'a, W: Write> Write for ZipWriteAdapter<'a, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn make_zip_options(level: u8) -> SimpleFileOptions {
    if level == 0 {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o644)
    } else {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(i64::from(level)))
            .unix_permissions(0o644)
    }
}

fn tmp_path_for(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_owned();
    let mut pb = PathBuf::from(s);
    let file_name = pb
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_else(|| "out.docx".to_string());
    pb.set_file_name(format!("{file_name}.tmp"));
    pb
}

#[derive(Debug)]
struct Args {
    input: PathBuf,
    output: PathBuf,
    word_index: usize,
    compression_level: u8,
}

impl Args {
    fn parse() -> Result<Self, Box<dyn std::error::Error>> {
        let mut it = std::env::args().skip(1);

        let mut positional: Vec<String> = Vec::new();
        let mut word_index = DEFAULT_WORD_INDEX;
        let mut compression_level: u8 = 0;

        while let Some(a) = it.next() {
            match a.as_str() {
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                "--word" | "-w" => {
                    let v = it.next().ok_or("missing value for --word")?;
                    word_index = v.parse::<usize>()?;
                }
                "--compression-level" | "-l" => {
                    let v = it.next().ok_or("missing value for --compression-level")?;
                    compression_level = v.parse::<u8>()?;
                }
                _ if a.starts_with('-') => {
                    return Err(format!("unknown option: {a}").into());
                }
                _ => positional.push(a),
            }
        }

        if positional.len() != 2 {
            print_help();
            return Err("expected: <input.docx> <output.docx>".into());
        }

        Ok(Self {
            input: PathBuf::from(&positional[0]),
            output: PathBuf::from(&positional[1]),
            word_index,
            compression_level,
        })
    }
}

fn print_help() {
    eprintln!(
        "\
docx-bold-word — bold N-th word from start in a docx (streaming).

USAGE:
  docx-bold-word <input.docx> <output.docx> [options]

OPTIONS:
  -w, --word <N>                 Word index from start (1-based). Default: 1000
  -l, --compression-level <0-9>  Output zip compression. Default: 0 (Stored)
  -h, --help                     Show this help
"
    );
}

// ---------------- XML transform ----------------

#[derive(Debug, Clone)]
struct WordState {
    current_word: usize,
    in_word: bool,
    found_target: bool,
    target_done: bool,
    // NEW: Отслеживаем, что целевое слово начато но не завершено
    target_in_progress: bool,
    target_text: String,
}

impl WordState {
    fn new() -> Self {
        Self {
            current_word: 0,
            in_word: false,
            found_target: false,
            target_done: false,
            target_in_progress: false,
            target_text: String::new(),
        }
    }

    fn consume_separator(&mut self, target: usize) {
        if self.in_word {
            if self.current_word == target {
                self.target_done = true;
                self.target_in_progress = false;
            }
            self.in_word = false;
        }
    }

    /// Возвращает byte-ranges в `s`, которые являются частью target-слова.
    /// Также возвращает флаг: началось ли target-слово в этом тексте
    fn consume_text(&mut self, s: &str, target: usize) -> (Vec<(usize, usize)>, bool) {
        let mut ranges = Vec::new();
        let mut range_start: Option<usize> = None;
        let mut word_started_here = false;

        for (i, ch) in s.char_indices() {
            if ch.is_whitespace() {
                if self.in_word {
                    if self.current_word == target {
                        if let Some(st) = range_start.take() {
                            ranges.push((st, i));
                        }
                        self.target_done = true;
                        self.target_in_progress = false;
                    }
                    self.in_word = false;
                }
            } else {
                if !self.in_word {
                    self.current_word += 1;
                    self.in_word = true;
                    if self.current_word == target {
                        self.found_target = true;
                        self.target_in_progress = true;
                        word_started_here = true;
                        range_start = Some(i);
                    }
                } else {
                    // продолжаем слово
                    if self.current_word == target && range_start.is_none() {
                        // слово началось в предыдущем run'е
                        self.found_target = true;
                        self.target_in_progress = true;
                        range_start = Some(i);
                    }
                }

                if self.current_word == target {
                    self.target_text.push(ch);
                }
            }
        }

        // Если слово ещё не закончилось к концу текста
        if self.in_word && self.current_word == target {
            if let Some(st) = range_start.take() {
                ranges.push((st, s.len()));
            }
        }

        (ranges, word_started_here)
    }
}

#[derive(Debug)]
struct TextNode {
    start: BytesStart<'static>,
    end: BytesEnd<'static>,
    content_events: Vec<Event<'static>>,
    text: String,
    bold_ranges: Vec<(usize, usize)>,
    plain_text_only: bool,
    word_continues_from_prev: bool,
}

#[derive(Debug)]
enum RunChild {
    Opaque(Vec<Event<'static>>),
    Text(TextNode),
}

#[derive(Debug)]
struct RunNode {
    start: BytesStart<'static>,
    end: BytesEnd<'static>,
    rpr: Option<Vec<Event<'static>>>,
    children: Vec<RunChild>,
    has_any_bold: bool,
    force_whole_run_bold: bool,
}

fn transform_document_xml<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    target_word: usize,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut reader = Reader::from_reader(BufReader::new(input));
    reader.config_mut().trim_text_start = false;
    reader.config_mut().trim_text_end = false;

    let mut writer = Writer::new(output);

    let mut buf = Vec::with_capacity(64 * 1024);

    let mut wp_prefix: Option<Vec<u8>> = None;
    let mut state = WordState::new();

    loop {
        buf.clear();
        let ev = reader.read_event_into(&mut buf)?;

        match ev {
            Event::Eof => break,

            Event::Start(e) => {
                if wp_prefix.is_none() && local_name(e.name().as_ref()) == b"document" {
                    wp_prefix = prefix_of(e.name().as_ref()).map(|p| p.to_vec());
                }

                if is_wp_tag(e.name().as_ref(), wp_prefix.as_deref(), b"p") {
                    state.consume_separator(target_word);
                }

                if is_wp_tag(e.name().as_ref(), wp_prefix.as_deref(), b"r") {
                    let run = read_run(
                        &mut reader,
                        e,
                        &mut state,
                        target_word,
                        wp_prefix.as_deref(),
                    )?;
                    if run.has_any_bold {
                        write_run_split(&mut writer, &run, wp_prefix.as_deref())?;
                    } else {
                        write_run_original(&mut writer, &run)?;
                    }
                } else {
                    writer.write_event(Event::Start(e.into_owned()))?;
                }
            }

            Event::Empty(e) => {
                if is_wp_separator(e.name().as_ref(), wp_prefix.as_deref()) {
                    state.consume_separator(target_word);
                }
                writer.write_event(Event::Empty(e.into_owned()))?;
            }

            Event::End(e) => {
                if is_wp_tag(e.name().as_ref(), wp_prefix.as_deref(), b"p") {
                    state.consume_separator(target_word);
                }
                writer.write_event(Event::End(e.into_owned()))?;
            }

            Event::Text(t) => {
                writer.write_event(Event::Text(t.into_owned()))?;
            }

            Event::Decl(d) => writer.write_event(Event::Decl(d.into_owned()))?,
            Event::PI(p) => writer.write_event(Event::PI(p.into_owned()))?,
            Event::Comment(c) => writer.write_event(Event::Comment(c.into_owned()))?,
            Event::DocType(d) => writer.write_event(Event::DocType(d.into_owned()))?,

            other => {
                writer.write_event(other.into_owned())?;
            }
        }
    }

    if state.in_word && state.current_word == target_word {
        state.target_done = true;
        state.target_in_progress = false;
    }

    if state.found_target {
        println!("word #{}: {}", target_word, state.target_text);
    }

    Ok(state.found_target)
}

fn read_run<R: io::BufRead>(
    reader: &mut Reader<R>,
    start_ev: BytesStart<'_>,
    state: &mut WordState,
    target_word: usize,
    wp_prefix: Option<&[u8]>,
) -> Result<RunNode, Box<dyn std::error::Error>> {
    let run_start = start_ev.into_owned();
    let run_end_name = run_start.name().as_ref().to_vec();

    let mut rpr: Option<Vec<Event<'static>>> = None;
    let mut children: Vec<RunChild> = Vec::new();
    let mut has_any_bold = false;
    let mut force_whole_run_bold = false;

    // КЛЮЧЕВОЕ ИСПРАВЛЕНИЕ: Если слово в процессе, весь run жирный
    let run_starts_mid_word = state.target_in_progress;

    let mut buf = Vec::with_capacity(32 * 1024);

    loop {
        buf.clear();
        let ev = reader.read_event_into(&mut buf)?;

        match ev {
            Event::End(e) if e.name().as_ref() == run_end_name.as_slice() => {
                let end = e.into_owned();

                // Если run начался внутри целевого слова, делаем весь run жирным
                if run_starts_mid_word {
                    force_whole_run_bold = true;
                    has_any_bold = true;
                }

                return Ok(RunNode {
                    start: run_start,
                    end,
                    rpr,
                    children,
                    has_any_bold,
                    force_whole_run_bold,
                });
            }

            Event::Start(e) => {
                if is_wp_tag(e.name().as_ref(), wp_prefix, b"rPr") {
                    let subtree = read_subtree(reader, Event::Start(e))?;
                    rpr = Some(subtree);
                } else if is_wp_tag(e.name().as_ref(), wp_prefix, b"t") {
                    let tn = read_text_node(reader, e, state, target_word)?;
                    if !tn.bold_ranges.is_empty() {
                        has_any_bold = true;
                        if !tn.plain_text_only || tn.word_continues_from_prev {
                            force_whole_run_bold = true;
                        }
                    }
                    children.push(RunChild::Text(tn));
                } else {
                    let subtree = read_subtree(reader, Event::Start(e))?;
                    if subtree_first_is_separator(&subtree, wp_prefix) {
                        state.consume_separator(target_word);
                    }
                    children.push(RunChild::Opaque(subtree));
                }
            }

            Event::Empty(e) => {
                if is_wp_tag(e.name().as_ref(), wp_prefix, b"rPr") {
                    rpr = Some(vec![Event::Empty(e.into_owned())]);
                } else {
                    let owned = Event::Empty(e.into_owned());
                    if event_is_separator(&owned, wp_prefix) {
                        state.consume_separator(target_word);
                    }
                    children.push(RunChild::Opaque(vec![owned.into_owned()]));
                }
            }

            Event::Text(t) => {
                let s = t.xml10_content()?.into_owned();

                if !s.trim().is_empty() {
                    let (ranges, _) = state.consume_text(&s, target_word);
                    if !ranges.is_empty() {
                        has_any_bold = true;
                        force_whole_run_bold = true;
                    }
                }

                children.push(RunChild::Opaque(vec![Event::Text(t.into_owned())]));
            }

            Event::Comment(c) => {
                children.push(RunChild::Opaque(vec![Event::Comment(c.into_owned())]))
            }
            Event::PI(p) => children.push(RunChild::Opaque(vec![Event::PI(p.into_owned())])),
            Event::Decl(d) => children.push(RunChild::Opaque(vec![Event::Decl(d.into_owned())])),
            Event::DocType(d) => {
                children.push(RunChild::Opaque(vec![Event::DocType(d.into_owned())]))
            }

            other => {
                children.push(RunChild::Opaque(vec![other.into_owned()]));
            }
        }
    }
}

fn read_text_node<R: io::BufRead>(
    reader: &mut Reader<R>,
    start: BytesStart<'_>,
    state: &mut WordState,
    target_word: usize,
) -> Result<TextNode, Box<dyn std::error::Error>> {
    let start_owned = start.into_owned();
    let end_name = start_owned.name().as_ref().to_vec();

    let mut buf = Vec::with_capacity(8 * 1024);

    let mut content_events: Vec<Event<'static>> = Vec::new();
    let mut text = String::new();
    let mut plain_text_only = true;

    loop {
        buf.clear();
        let ev = reader.read_event_into(&mut buf)?;

        match ev {
            Event::End(e) if e.name().as_ref() == end_name.as_slice() => {
                let end = e.into_owned();
                let (bold_ranges, word_started_here) = state.consume_text(&text, target_word);
                let bold_ranges = &bold_ranges;
                return Ok(TextNode {
                    start: start_owned,
                    end,
                    content_events,
                    text,
                    bold_ranges: bold_ranges.clone(),
                    plain_text_only,
                    word_continues_from_prev: !word_started_here && !bold_ranges.is_empty(),
                });
            }
            Event::Text(t) => {
                let s = t.xml10_content()?.into_owned();
                text.push_str(&s);
                content_events.push(Event::Text(t.into_owned()));
            }
            Event::CData(c) => {
                let s = decode_cdata(reader, &c)?;
                text.push_str(&s);
                content_events.push(Event::CData(c.into_owned()));
            }
            other => {
                plain_text_only = false;
                content_events.push(other.into_owned());
            }
        }
    }
}

fn decode_cdata<R: io::BufRead>(
    reader: &Reader<R>,
    c: &BytesCData<'_>,
) -> Result<String, Box<dyn std::error::Error>> {
    let raw = c.as_ref();
    let s = reader.decoder().decode(raw)?;
    Ok(s.to_string())
}

fn read_subtree<R: io::BufRead>(
    reader: &mut Reader<R>,
    first: Event<'_>,
) -> Result<Vec<Event<'static>>, Box<dyn std::error::Error>> {
    let mut out: Vec<Event<'static>> = Vec::new();
    out.push(first.into_owned());

    let mut depth: i32 = match out[0] {
        Event::Start(_) => 1,
        _ => 0,
    };

    if depth == 0 {
        return Ok(out);
    }

    let mut buf = Vec::with_capacity(16 * 1024);

    while depth > 0 {
        buf.clear();
        let ev = reader.read_event_into(&mut buf)?;
        match ev {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        out.push(ev.into_owned());
    }

    Ok(out)
}

fn write_run_original<W: Write>(
    writer: &mut Writer<W>,
    run: &RunNode,
) -> Result<(), Box<dyn std::error::Error>> {
    writer.write_event(Event::Start(run.start.clone()))?;
    if let Some(rpr) = &run.rpr {
        for e in rpr {
            writer.write_event(e.clone())?;
        }
    }
    for ch in &run.children {
        match ch {
            RunChild::Opaque(evts) => {
                for e in evts {
                    writer.write_event(e.clone())?;
                }
            }
            RunChild::Text(tn) => {
                writer.write_event(Event::Start(tn.start.clone()))?;
                for e in &tn.content_events {
                    writer.write_event(e.clone())?;
                }
                writer.write_event(Event::End(tn.end.clone()))?;
            }
        }
    }
    writer.write_event(Event::End(run.end.clone()))?;
    Ok(())
}

fn write_run_split<W: Write>(
    writer: &mut Writer<W>,
    run: &RunNode,
    wp_prefix: Option<&[u8]>,
) -> Result<(), Box<dyn std::error::Error>> {
    if run.force_whole_run_bold {
        return write_run_whole_bold(writer, run, wp_prefix);
    }

    #[derive(Default)]
    struct Segment {
        bold: bool,
        items: Vec<RunChildPiece>,
    }

    #[derive(Debug)]
    enum RunChildPiece {
        Opaque(Vec<Event<'static>>),
        TextPiece {
            start: BytesStart<'static>,
            text: String,
            end: BytesEnd<'static>,
        },
    }

    let mut segments: Vec<Segment> = Vec::new();
    let mut cur = Segment {
        bold: false,
        items: Vec::new(),
    };

    for ch in &run.children {
        match ch {
            RunChild::Opaque(evts) => {
                cur.items.push(RunChildPiece::Opaque(evts.clone()));
            }
            RunChild::Text(tn) => {
                let pieces = split_text_by_ranges(&tn.text, &tn.bold_ranges);
                for (is_bold, piece_text) in pieces {
                    if piece_text.is_empty() {
                        continue;
                    }
                    if is_bold != cur.bold && !cur.items.is_empty() {
                        segments.push(cur);
                        cur = Segment {
                            bold: is_bold,
                            items: Vec::new(),
                        };
                    } else {
                        cur.bold = is_bold;
                    }
                    cur.items.push(RunChildPiece::TextPiece {
                        start: tn.start.clone(),
                        text: piece_text,
                        end: tn.end.clone(),
                    });
                }
            }
        }
    }

    if !cur.items.is_empty() {
        segments.push(cur);
    }

    if segments.is_empty() {
        return write_run_original(writer, run);
    }

    for seg in segments {
        writer.write_event(Event::Start(run.start.clone()))?;

        if seg.bold {
            let bold_rpr = make_bold_rpr(run.rpr.as_ref(), wp_prefix)?;
            for e in bold_rpr {
                writer.write_event(e)?;
            }
        } else if let Some(rpr) = &run.rpr {
            for e in rpr {
                writer.write_event(e.clone())?;
            }
        }

        for it in seg.items {
            match it {
                RunChildPiece::Opaque(evts) => {
                    for e in evts {
                        writer.write_event(e)?;
                    }
                }
                RunChildPiece::TextPiece { start, text, end } => {
                    let mut st = start.clone();
                    ensure_xml_space_preserve(&mut st, &text);
                    writer.write_event(Event::Start(st))?;
                    writer.write_event(Event::Text(BytesText::new(&text).into_owned()))?;
                    writer.write_event(Event::End(end.clone()))?;
                }
            }
        }

        writer.write_event(Event::End(run.end.clone()))?;
    }

    Ok(())
}

fn split_text_by_ranges(s: &str, ranges: &[(usize, usize)]) -> Vec<(bool, String)> {
    if ranges.is_empty() {
        return vec![(false, s.to_string())];
    }
    let mut out = Vec::new();
    let mut last = 0usize;
    for &(a, b) in ranges {
        if last < a {
            out.push((false, s[last..a].to_string()));
        }
        if a < b {
            out.push((true, s[a..b].to_string()));
        }
        last = b;
    }
    if last < s.len() {
        out.push((false, s[last..].to_string()));
    }
    out
}

fn ensure_xml_space_preserve(tag: &mut BytesStart<'static>, text: &str) {
    let need = text
        .chars()
        .next()
        .map(|c| c.is_whitespace())
        .unwrap_or(false)
        || text
            .chars()
            .last()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);

    if !need {
        return;
    }

    let mut has = false;
    for a in tag.attributes().with_checks(false) {
        if let Ok(attr) = a {
            if attr.key.as_ref() == b"xml:space" {
                has = true;
                break;
            }
        }
    }
    if !has {
        tag.push_attribute(("xml:space", "preserve"));
    }
}

fn make_bold_rpr(
    original: Option<&Vec<Event<'static>>>,
    wp_prefix: Option<&[u8]>,
) -> Result<Vec<Event<'static>>, Box<dyn std::error::Error>> {
    let pfx = wp_prefix.unwrap_or(b"w");
    let rpr_name = format!("{}:rPr", String::from_utf8_lossy(pfx));
    let b_name = format!("{}:b", String::from_utf8_lossy(pfx));
    let bcs_name = format!("{}:bCs", String::from_utf8_lossy(pfx));

    let mut events: Vec<Event<'static>> = if let Some(orig) = original {
        orig.clone()
    } else {
        vec![
            Event::Start(BytesStart::new(rpr_name.as_str()).into_owned()),
            Event::End(BytesEnd::new(rpr_name.as_str()).into_owned()),
        ]
    };

    // Нормализуем случаи:
    // - если rPr был Empty (<w:rPr/>) — разворачиваем в Start + End
    if events.len() == 1 {
        if let Event::Empty(e) = &events[0] {
            let name = e.name().as_ref().to_vec();
            let name_str = String::from_utf8_lossy(&name).into_owned();
            let start = BytesStart::new(name_str.as_str()).into_owned();
            let mut st = start;
            for a in e.attributes().with_checks(false) {
                if let Ok(attr) = a {
                    st.push_attribute((attr.key.as_ref(), attr.value.as_ref()));
                }
            }
            let end = BytesEnd::new(name_str.as_str()).into_owned();
            events = vec![Event::Start(st), Event::End(end)];
        }
    }

    // Ищем b/bCs в rPr; для надёжности обеспечиваем наличие ОБОИХ.
    // Word использует w:b для латиницы/обычного текста, а w:bCs для complex scripts.
    let mut has_b = false;
    let mut has_bcs = false;
    for ev in &mut events {
        match ev {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.name();
                let ln = local_name(name.as_ref());
                if ln == b"b" {
                    has_b = true;
                    set_val_attr_to_one(e, wp_prefix);
                } else if ln == b"bCs" {
                    has_bcs = true;
                    set_val_attr_to_one(e, wp_prefix);
                }
            }
            _ => {}
        }
    }

    if !has_b || !has_bcs {
        let insert_pos = events
            .iter()
            .rposition(|e| matches!(e, Event::End(_)))
            .unwrap_or(events.len());

        if !has_b {
            let bold_empty = Event::Empty(BytesStart::new(b_name.as_str()).into_owned());
            events.insert(insert_pos, bold_empty);
        }
        if !has_bcs {
            let mut bcs = BytesStart::new(bcs_name.as_str()).into_owned();
            let k = format!("{}:val", String::from_utf8_lossy(pfx));
            bcs.push_attribute((k.as_str(), "1"));
            let bcs_empty = Event::Empty(bcs);
            let insert_pos = events
                .iter()
                .rposition(|e| matches!(e, Event::End(_)))
                .unwrap_or(events.len());
            events.insert(insert_pos, bcs_empty);
        }
    }

    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_bold_rpr_inserts_b_when_only_bcs_present() {
        let rpr = vec![
            Event::Start(BytesStart::new("w:rPr").into_owned()),
            Event::Empty(BytesStart::new("w:bCs").into_owned()),
            Event::End(BytesEnd::new("w:rPr").into_owned()),
        ];
        let out = make_bold_rpr(Some(&rpr), Some(b"w")).unwrap();

        let mut has_b = false;
        let mut has_bcs = false;
        for ev in &out {
            match ev {
                Event::Start(e) | Event::Empty(e) => {
                    let name = e.name().as_ref().to_vec();
                    let ln = local_name(&name);
                    if ln == b"b" {
                        has_b = true;
                    } else if ln == b"bCs" {
                        has_bcs = true;
                    }
                }
                _ => {}
            }
        }

        assert!(has_b);
        assert!(has_bcs);
    }
}

fn set_val_attr_to_one(tag: &mut BytesStart<'static>, wp_prefix: Option<&[u8]>) {
    let mut attrs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut found = false;

    for a in tag.attributes().with_checks(false) {
        if let Ok(attr) = a {
            let key = attr.key.as_ref().to_vec();
            let ln = local_name(&key);
            if ln == b"val" {
                attrs.push((key, b"1".to_vec()));
                found = true;
            } else {
                attrs.push((key, attr.value.as_ref().to_vec()));
            }
        }
    }

    let name = tag.name().as_ref().to_vec();
    let name_str = String::from_utf8_lossy(&name).into_owned();
    let mut rebuilt = BytesStart::new(name_str.as_str()).into_owned();
    for (k, v) in attrs {
        rebuilt.push_attribute((k.as_slice(), v.as_slice()));
    }
    if !found {
        let pfx = wp_prefix.unwrap_or(b"w");
        let k = format!("{}:val", String::from_utf8_lossy(pfx));
        rebuilt.push_attribute((k.as_str(), "1"));
    }

    *tag = rebuilt;
}

fn subtree_first_is_separator(subtree: &[Event<'static>], wp_prefix: Option<&[u8]>) -> bool {
    subtree
        .first()
        .map(|e| event_is_separator(e, wp_prefix))
        .unwrap_or(false)
}

fn event_is_separator(ev: &Event<'static>, wp_prefix: Option<&[u8]>) -> bool {
    match ev {
        Event::Empty(e) | Event::Start(e) => is_wp_separator(e.name().as_ref(), wp_prefix),
        _ => false,
    }
}

fn is_wp_separator(name: &[u8], wp_prefix: Option<&[u8]>) -> bool {
    is_wp_tag(name, wp_prefix, b"tab")
        || is_wp_tag(name, wp_prefix, b"br")
        || is_wp_tag(name, wp_prefix, b"cr")
        || is_wp_tag(name, wp_prefix, b"p")
}

fn is_wp_tag(name: &[u8], wp_prefix: Option<&[u8]>, local: &[u8]) -> bool {
    match wp_prefix {
        Some(pfx) => {
            if let Some(i) = memchr(b':', name) {
                &name[..i] == pfx && &name[i + 1..] == local
            } else {
                false
            }
        }
        None => local_name(name) == local,
    }
}

fn prefix_of(name: &[u8]) -> Option<&[u8]> {
    memchr(b':', name).map(|i| &name[..i])
}

fn local_name(name: &[u8]) -> &[u8] {
    match memchr(b':', name) {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

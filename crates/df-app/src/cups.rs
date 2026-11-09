//! Printing through CUPS: which printers there are, what each one can do,
//! and the `lp` call that hands one a file.
//!
//! delightviewer's module (`dlv-app/src/cups.rs`), kept the same on purpose:
//! the two programs put up one print card and send one kind of request, so a
//! fix to either belongs in both.
//!
//! **The command-line tools, not libcups.** `lpstat`, `lpoptions` and `lp`
//! ship with every CUPS install and talk to the same scheduler a linked
//! libcups would, so shelling out costs nothing in reach and adds no
//! dependency. Every call is a short-lived process that blocks until the
//! scheduler answers, so none of them runs on the event loop: the card asks
//! its questions on a thread of its own (`crate::printcard`) and the print
//! itself is a job on the task engine (`crate::print::print_file`).
//!
//! **Parsing is kept apart from running**, so the parsers are tested against
//! the tools' real output rather than against a printer. That output is
//! localized, and the parsers read English words out of it ("is idle", "request
//! id is"), so every tool runs under `LC_ALL=C`.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// The env var that turns [`send`] into a log line. Set, nothing reaches a
/// printer: the argv is logged and a made-up job id comes back. It is the test
/// hook, and it is how a print is checked end to end on a machine with a real
/// printer attached.
pub const DRY_RUN: &str = "DF_PRINT_DRY_RUN";

/// One CUPS destination, as `lpstat -p -d` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    pub name: String,
    pub is_default: bool,
    /// `idle`, `printing` or `stopped` — the scheduler's word for it, shown
    /// dimly beside the name when it is anything but idle.
    pub state: String,
}

/// One of a printer's PPD options, as `lpoptions -l` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterOption {
    /// What `-o` takes: `PageSize`, `Duplex`, `ColorModel`…
    pub keyword: String,
    /// The driver's own name for it: `Media Size`, `Output Mode`…
    pub label: String,
    pub values: Vec<String>,
    /// Index into `values` of the one the driver marked with `*`.
    pub default: usize,
}

impl PrinterOption {
    /// The starred value.
    pub fn default_value(&self) -> Option<&str> {
        self.values.get(self.default).map(String::as_str)
    }
}

/// Which way up the sheet goes. `Auto` passes nothing and leaves it to
/// cups-filters, which turns a wide picture onto a tall page by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Orientation {
    #[default]
    Auto,
    Portrait,
    Landscape,
}

/// Everything one `lp` call says, gathered by the print card and carried to
/// each file's print job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LpRequest {
    pub printer: String,
    pub copies: u32,
    /// `lp -P` syntax (`1-3,5`) — a PDF's pages only; a picture has one.
    pub pages: Option<String>,
    /// A `PageSize` value, sent as `media=`.
    pub page_size: Option<String>,
    pub orientation: Orientation,
    pub fit_to_page: bool,
    pub color_model: Option<String>,
    /// Draw a PDF's pages in grey (`crate::print`): the printer has no
    /// colour, or greyscale was chosen. Not an `lp` option — it is how the
    /// pictures `lp` is handed are made.
    pub grey: bool,
    pub duplex: Option<String>,
    pub quality: Option<String>,
    /// The source file's name — what the queue shows, rather than the temp
    /// file's.
    pub title: String,
}

/// The printers CUPS knows about, default flagged. Blocking: call it from a
/// thread.
pub fn list_printers() -> Result<Vec<Printer>, String> {
    let out = Command::new("lpstat")
        .args(["-p", "-d"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "lpstat is not installed — printing needs CUPS".into(),
            _ => format!("lpstat: {e}"),
        })?;
    let printers = parse_lpstat(&String::from_utf8_lossy(&out.stdout));
    if out.status.success() || !printers.is_empty() {
        return Ok(printers);
    }
    // A scheduler with nothing configured answers on stderr and with a
    // failing status — but "there are none" is an answer, not an error.
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if err.contains("No destinations") {
        return Ok(Vec::new());
    }
    Err(match err.is_empty() {
        true => format!("lpstat exited with {}", out.status),
        false => err,
    })
}

/// Read `lpstat -p -d`. One `printer NAME …` line per destination, indented
/// continuation lines (the reason a printer is stopped) that say nothing this
/// needs, and one line about the system default — which may say there is none.
pub fn parse_lpstat(out: &str) -> Vec<Printer> {
    let mut printers = Vec::new();
    let mut default: Option<&str> = None;
    for line in out.lines() {
        // Continuations are indented; everything this reads starts the line.
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        if let Some(name) = line.strip_prefix("system default destination:") {
            default = Some(name.trim());
            continue;
        }
        let Some(rest) = line.strip_prefix("printer ") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once(' ') else {
            continue;
        };
        let rest = rest.trim_start();
        // The scheduler's three sentences: `is idle.`, `now printing name-12.`
        // and `disabled since …` — a disabled queue is a stopped printer.
        let state = if rest.starts_with("is idle") {
            "idle".to_string()
        } else if rest.starts_with("now printing") {
            "printing".to_string()
        } else if rest.starts_with("disabled") {
            "stopped".to_string()
        } else {
            rest.strip_prefix("is ")
                .unwrap_or(rest)
                .split_whitespace()
                .next()
                .unwrap_or("unknown")
                .trim_end_matches('.')
                .to_string()
        };
        printers.push(Printer {
            name: name.to_string(),
            is_default: false,
            state,
        });
    }
    if let Some(default) = default {
        // A default can name an *instance* (`brother/duplex`), which is a
        // saved set of options on a queue rather than a queue of its own; the
        // queue is what is being flagged.
        let queue = default.split('/').next().unwrap_or(default);
        for p in &mut printers {
            p.is_default = p.name == queue;
        }
    }
    printers
}

/// What `name` can do. Blocking: call it from a thread.
pub fn printer_options(name: &str) -> Result<Vec<PrinterOption>, String> {
    let out = Command::new("lpoptions")
        .args(["-p", name, "-l"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("lpoptions: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(match err.is_empty() {
            true => format!("lpoptions exited with {}", out.status),
            false => err,
        });
    }
    Ok(parse_lpoptions(&String::from_utf8_lossy(&out.stdout)))
}

/// Read `lpoptions -l`: `Keyword/Label: one *two three`, the star on the
/// driver's default.
///
/// A `Custom.WIDTHxHEIGHT` value is dropped wherever it turns up. It is not a
/// size, it is the *template* for one, and sending it back as written asks the
/// printer for a page called "WIDTHxHEIGHT".
pub fn parse_lpoptions(out: &str) -> Vec<PrinterOption> {
    let mut options = Vec::new();
    for line in out.lines() {
        let Some((head, tail)) = line.split_once(':') else {
            continue;
        };
        let (keyword, label) = match head.split_once('/') {
            Some((k, l)) => (k.trim(), l.trim()),
            None => (head.trim(), head.trim()),
        };
        if keyword.is_empty() {
            continue;
        }
        let mut values = Vec::new();
        let mut default = 0;
        for word in tail.split_whitespace() {
            let (starred, value) = match word.strip_prefix('*') {
                Some(v) => (true, v),
                None => (false, word),
            };
            if value.starts_with("Custom.") || value.is_empty() {
                continue;
            }
            if starred {
                default = values.len();
            }
            values.push(value.to_string());
        }
        if values.is_empty() {
            continue;
        }
        options.push(PrinterOption {
            keyword: keyword.to_string(),
            label: label.to_string(),
            values,
            default,
        });
    }
    options
}

/// The argv for one `lp` call, without the program name.
///
/// Only what was chosen is said. `Auto` orientation and an absent row send
/// nothing, so the printer's own default — or cups-filters' rotation — stands.
/// Scale is the exception, said both ways: `fit-to-page`, or
/// `print-scaling=none` for actual size. cups-filters' own default is
/// `print-scaling=auto`, which still shrinks a page bigger than the paper, so
/// saying nothing is not "actual size".
///
/// The file comes after `--`, so a source whose name starts with a dash is a
/// file and not an option.
pub fn lp_args(req: &LpRequest, file: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "-d".into(),
        req.printer.clone().into(),
        "-n".into(),
        req.copies.clamp(1, 99).to_string().into(),
        "-t".into(),
        req.title.clone().into(),
    ];
    if let Some(pages) = &req.pages {
        args.push("-P".into());
        args.push(pages.clone().into());
    }
    let mut options: Vec<String> = Vec::new();
    if let Some(size) = &req.page_size {
        options.push(format!("media={size}"));
    }
    // IPP's enum: 3 is portrait, 4 is landscape.
    match req.orientation {
        Orientation::Auto => {}
        Orientation::Portrait => options.push("orientation-requested=3".into()),
        Orientation::Landscape => options.push("orientation-requested=4".into()),
    }
    options.push(match req.fit_to_page {
        true => "fit-to-page".into(),
        false => "print-scaling=none".into(),
    });
    if let Some(model) = &req.color_model {
        options.push(format!("ColorModel={model}"));
    }
    if let Some(duplex) = &req.duplex {
        options.push(format!("Duplex={duplex}"));
    }
    if let Some(quality) = &req.quality {
        options.push(format!("cupsPrintQuality={quality}"));
    }
    for option in options {
        args.push("-o".into());
        args.push(option.into());
    }
    args.push("--".into());
    args.push(file.as_os_str().to_owned());
    args
}

/// Hand `file` to `lp`, and say which job it became.
///
/// `lp` reads the file into the scheduler's spool before it exits, so the
/// caller may delete it as soon as this returns, whatever it returned. The
/// error is `lp`'s own stderr, which is already a sentence ("The printer or
/// class does not exist.").
pub fn send(req: &LpRequest, file: &Path) -> Result<Option<String>, String> {
    let args = lp_args(req, file);
    // A test build never prints, set or not: a test that reached a real
    // printer would be a test that wasted paper, and the one machine this was
    // written on has a printer on it.
    if cfg!(test) || std::env::var_os(DRY_RUN).is_some() {
        let argv: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // The size proves the file was there to be printed — what a dry run
        // is checking is everything up to the printer, and that includes the
        // bake that made it.
        let bytes = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        log::info!(
            "{DRY_RUN}: lp {} ({bytes} bytes; nothing sent)",
            argv.join(" ")
        );
        return Ok(Some("dry-run".into()));
    }
    let out = Command::new("lp")
        .args(&args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "lp is not installed — printing needs CUPS".into(),
            _ => format!("lp: {e}"),
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(match err.is_empty() {
            true => format!("lp exited with {}", out.status),
            // `lp: ` is the program introducing itself, which the toast
            // already does by saying what failed.
            false => err.strip_prefix("lp: ").unwrap_or(&err).to_string(),
        });
    }
    Ok(parse_job_id(&String::from_utf8_lossy(&out.stdout)))
}

/// `request id is brother-12 (1 file(s))` → `brother-12`.
pub fn parse_job_id(out: &str) -> Option<String> {
    let (_, rest) = out.split_once("request id is ")?;
    rest.split_whitespace().next().map(str::to_string)
}

/// Is `s` a page list `lp -P` will take for a document of `page_count` pages?
///
/// The subset this checks is the one worth typing: page numbers and `a-b`
/// ranges, comma separated, counted from 1. Spaces around the pieces are
/// forgiven — `1, 3` is what people type — and [`pages_arg`] strips them before
/// the list goes to `lp`. The error is a sentence for the card's footnote.
pub fn validate_pages(s: &str, page_count: usize) -> Result<(), String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("Type the pages to print, like 1-3,5".into());
    }
    let page = |t: &str| -> Result<usize, String> {
        let t = t.trim();
        if t.is_empty() {
            return Err("A range needs a page at each end".into());
        }
        let n: usize = t
            .parse()
            .map_err(|_| format!("“{t}” is not a page number"))?;
        if n == 0 {
            return Err("Pages are counted from 1".into());
        }
        if n > page_count {
            return Err(match page_count {
                1 => format!("There is no page {n} — the document has 1 page"),
                c => format!("There is no page {n} — the document has {c} pages"),
            });
        }
        Ok(n)
    };
    for part in s.split(',') {
        if part.trim().is_empty() {
            return Err("A comma with no page after it".into());
        }
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (page(a)?, page(b)?);
                if a > b {
                    return Err(format!("{a}-{b} runs backwards"));
                }
            }
            None => {
                page(part)?;
            }
        }
    }
    Ok(())
}

/// The page list as `lp` should see it: what was typed, without the spaces
/// [`validate_pages`] forgave.
pub fn pages_arg(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The pages a list [`validate_pages`] accepted names, zero-based and in the
/// order typed — what a PDF's pictures are drawn for, so only those pages are
/// drawn. A piece that does not read as pages is skipped rather than guessed
/// at; the card never lets one through.
pub fn page_list(s: &str, page_count: usize) -> Vec<usize> {
    let page = |t: &str| {
        t.trim()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=page_count).contains(n))
    };
    let mut out = Vec::new();
    for part in s.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Some(a), Some(b)) = (page(a), page(b)) {
                    out.extend((a..=b).map(|n| n - 1));
                }
            }
            None => out.extend(page(part).map(|n| n - 1)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// This machine's `lpstat -p -d`, verbatim: one idle printer, a
    /// continuation line, and no default.
    const LPSTAT_NO_DEFAULT: &str = "printer brother is idle.  enabled since Thu 01 Oct 2026 03:34:00 PM CDT\n\tWaiting for job to complete.\nno system default destination\n";

    #[test]
    fn a_printer_with_no_system_default_is_found_and_not_flagged() {
        assert_eq!(
            parse_lpstat(LPSTAT_NO_DEFAULT),
            vec![Printer {
                name: "brother".into(),
                is_default: false,
                state: "idle".into(),
            }]
        );
    }

    #[test]
    fn the_system_default_is_flagged() {
        let out = "printer brother is idle.  enabled since Thu 01 Oct 2026 03:34:00 PM CDT\n\tWaiting for job to complete.\nsystem default destination: brother\n";
        let printers = parse_lpstat(out);
        assert_eq!(printers.len(), 1);
        assert!(printers[0].is_default);
    }

    /// Several queues, in the three states the scheduler reports, with the
    /// default naming an instance of the second.
    #[test]
    fn every_state_reads_and_an_instance_default_flags_its_queue() {
        let out = "printer brother is idle.  enabled since Thu 01 Oct 2026 03:34:00 PM CDT\n\
                   printer office now printing office-41.  enabled since Thu 01 Oct 2026 09:00:00 AM CDT\n\
                   printer label disabled since Wed 30 Sep 2026 05:12:00 PM CDT -\n\
                   \tPaused\n\
                   system default destination: office/duplex\n";
        let printers = parse_lpstat(out);
        let states: Vec<(&str, &str, bool)> = printers
            .iter()
            .map(|p| (p.name.as_str(), p.state.as_str(), p.is_default))
            .collect();
        assert_eq!(
            states,
            vec![
                ("brother", "idle", false),
                ("office", "printing", true),
                ("label", "stopped", false),
            ]
        );
    }

    #[test]
    fn no_printers_is_an_empty_list() {
        assert!(parse_lpstat("").is_empty());
        assert!(parse_lpstat("no system default destination\n").is_empty());
    }

    /// This machine's `lpoptions -p brother -l`, verbatim.
    const LPOPTIONS_BROTHER: &str = "PageSize/Media Size: 195x270mm 210x270mm 215x345mm 3x5 A4 A5 A6 B5 B6 Env10 EnvC5 EnvDL EnvMonarch Executive FanFoldGermanLegal ISOB5 Legal *Letter Oficio Custom.WIDTHxHEIGHT\n\
InputSlot/Media Source: *Auto Manual Main\n\
MediaType/Media Type: *Stationery StationeryLightweight StationeryHeavyweight Envelope EnvelopeHeavyweight EnvelopeLightweight Labels StationeryBond Com.brotherThicker Com.brotherRecycled\n\
cupsPrintQuality/cupsPrintQuality: Draft *Normal High\n\
ColorModel/Output Mode: *Gray\n\
Duplex/Duplex: *None DuplexNoTumble DuplexTumble\n\
OutputBin/OutputBin: *FaceDown\n";

    #[test]
    fn the_options_read_with_their_starred_defaults() {
        let options = parse_lpoptions(LPOPTIONS_BROTHER);
        let keywords: Vec<&str> = options.iter().map(|o| o.keyword.as_str()).collect();
        assert_eq!(
            keywords,
            vec![
                "PageSize",
                "InputSlot",
                "MediaType",
                "cupsPrintQuality",
                "ColorModel",
                "Duplex",
                "OutputBin"
            ]
        );
        let size = &options[0];
        assert_eq!(size.label, "Media Size");
        assert_eq!(size.default_value(), Some("Letter"));
        assert_eq!(size.values.len(), 19);
        assert_eq!(size.values.first().map(String::as_str), Some("195x270mm"));
        assert_eq!(size.values.last().map(String::as_str), Some("Oficio"));
        let quality = &options[3];
        assert_eq!(quality.values, vec!["Draft", "Normal", "High"]);
        assert_eq!(quality.default, 1);
        let colour = &options[4];
        assert_eq!(colour.label, "Output Mode");
        assert_eq!(colour.values, vec!["Gray"]);
        assert_eq!(colour.default, 0);
        let duplex = &options[5];
        assert_eq!(
            duplex.values,
            vec!["None", "DuplexNoTumble", "DuplexTumble"]
        );
        assert_eq!(duplex.default_value(), Some("None"));
    }

    /// The template is not a size, so it is never offered as one.
    #[test]
    fn the_custom_size_template_is_dropped() {
        let options = parse_lpoptions(LPOPTIONS_BROTHER);
        assert!(!options[0].values.iter().any(|v| v.starts_with("Custom.")));
    }

    fn request() -> LpRequest {
        LpRequest {
            printer: "brother".into(),
            copies: 1,
            pages: None,
            page_size: None,
            orientation: Orientation::Auto,
            fit_to_page: false,
            color_model: None,
            grey: false,
            duplex: None,
            quality: None,
            title: "photo.jpg".into(),
        }
    }

    fn argv(req: &LpRequest, file: &str) -> Vec<String> {
        lp_args(req, &PathBuf::from(file))
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// The least a print says: where, how many, what to call it, at what
    /// scale, the file. Actual size is said out loud — left unsaid,
    /// cups-filters would still shrink a page that does not fit.
    #[test]
    fn a_plain_request_says_only_the_essentials() {
        assert_eq!(
            argv(&request(), "/tmp/photo.png"),
            vec![
                "-d",
                "brother",
                "-n",
                "1",
                "-t",
                "photo.jpg",
                "-o",
                "print-scaling=none",
                "--",
                "/tmp/photo.png"
            ]
        );
    }

    #[test]
    fn every_choice_becomes_its_own_flag() {
        let req = LpRequest {
            copies: 3,
            pages: Some("1-2".into()),
            page_size: Some("A4".into()),
            orientation: Orientation::Landscape,
            fit_to_page: true,
            color_model: Some("Gray".into()),
            duplex: Some("DuplexNoTumble".into()),
            quality: Some("High".into()),
            ..request()
        };
        assert_eq!(
            argv(&req, "/tmp/doc.pdf"),
            vec![
                "-d",
                "brother",
                "-n",
                "3",
                "-t",
                "photo.jpg",
                "-P",
                "1-2",
                "-o",
                "media=A4",
                "-o",
                "orientation-requested=4",
                "-o",
                "fit-to-page",
                "-o",
                "ColorModel=Gray",
                "-o",
                "Duplex=DuplexNoTumble",
                "-o",
                "cupsPrintQuality=High",
                "--",
                "/tmp/doc.pdf",
            ]
        );
        let portrait = LpRequest {
            orientation: Orientation::Portrait,
            ..request()
        };
        assert!(argv(&portrait, "/tmp/a.png").contains(&"orientation-requested=3".to_string()));
        // Fit and actual size are one choice, so exactly one of them is said.
        let scaling = |req: &LpRequest| -> Vec<String> {
            argv(req, "/tmp/a.png")
                .into_iter()
                .filter(|a| a == "fit-to-page" || a.starts_with("print-scaling"))
                .collect()
        };
        assert_eq!(scaling(&req), vec!["fit-to-page"]);
        assert_eq!(scaling(&request()), vec!["print-scaling=none"]);
    }

    /// Auto is the absence of an answer, so it sends none — cups-filters
    /// turns the page by itself.
    #[test]
    fn auto_orientation_sends_nothing() {
        let args = argv(&request(), "/tmp/a.png");
        assert!(!args.iter().any(|a| a.starts_with("orientation")));
    }

    /// A file whose name starts with a dash is still a file.
    #[test]
    fn the_file_comes_after_the_end_of_options() {
        let args = argv(&request(), "-scan.png");
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args[args.len() - 1], "-scan.png");
    }

    #[test]
    fn copies_are_kept_in_range() {
        let req = LpRequest {
            copies: 0,
            ..request()
        };
        assert_eq!(argv(&req, "/tmp/a.png")[3], "1");
        let req = LpRequest {
            copies: 500,
            ..request()
        };
        assert_eq!(argv(&req, "/tmp/a.png")[3], "99");
    }

    /// The pages a list names, counted from zero, in the order typed.
    #[test]
    fn a_page_list_names_its_pages_from_zero() {
        assert_eq!(page_list("1-3,5", 6), vec![0, 1, 2, 4]);
        assert_eq!(page_list(" 2 , 1 ", 3), vec![1, 0]);
        assert_eq!(page_list("4", 4), vec![3]);
        assert!(page_list("9", 4).is_empty());
    }

    #[test]
    fn the_job_id_is_read_out_of_lps_answer() {
        assert_eq!(
            parse_job_id("request id is brother-12 (1 file(s))\n").as_deref(),
            Some("brother-12")
        );
        assert_eq!(parse_job_id(""), None);
        assert_eq!(parse_job_id("something else entirely"), None);
    }

    /// The dry run is what lets a print be driven end to end without paper —
    /// and a test build is always one, whatever the environment says.
    #[test]
    fn a_dry_run_sends_nothing_and_says_so() {
        let dir = df_core::test_support::TempTree::new("cups-dry-run");
        let file = dir.file("page.png", b"not really a png");
        assert_eq!(send(&request(), &file), Ok(Some("dry-run".into())));
    }

    #[test]
    fn page_lists_lp_takes_are_accepted() {
        for ok in ["1", "1-3", "1-3,5", "2,3", "3-3", " 1 , 2-3 ", "1-2,5", "5"] {
            assert_eq!(validate_pages(ok, 5), Ok(()), "{ok:?}");
        }
    }

    #[test]
    fn page_lists_lp_would_refuse_or_misread_are_not() {
        for bad in [
            "", "0", "4", "3-2", "1,,2", "1,", "a", "1-", "-2", "1-2-3", "1.5", "1 2",
        ] {
            assert!(validate_pages(bad, 3).is_err(), "{bad:?} passed");
        }
        assert_eq!(
            validate_pages("5", 3),
            Err("There is no page 5 — the document has 3 pages".into())
        );
        assert_eq!(validate_pages("3-1", 3), Err("3-1 runs backwards".into()));
        assert_eq!(
            validate_pages("0", 3),
            Err("Pages are counted from 1".into())
        );
    }

    #[test]
    fn the_page_list_goes_to_lp_without_its_spaces() {
        assert_eq!(pages_arg(" 1 , 2-3 "), "1,2-3");
    }
}

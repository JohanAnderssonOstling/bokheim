use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use book_content::BookFormat as BookSourceFormat;
use html::resources::ResourceProvider;
use html::text::{FontMetrics, GlyphHandle, GlyphResourceGeneration, GlyphShaper, ShapedGlyph, ShapedRun, TextRunShapeRequest};
use html_pipeline::PipelineSession;
use html_pipeline::engine::{GlyphResourceStore, LayoutConstraints, LayoutRequest};
use html_pipeline::parse_html_document;
use html_pipeline::{BookStylesheetCache, DocumentFactory, PipelineInputs, PreparationTimings, ResourceContext, StyleEnvironment};
use html_pipeline_tools::BookSource;

#[derive(Default)]
struct ProfileShaper {
    glyphs: HashMap<(char, u32), GlyphHandle>,
    generation: GlyphResourceGeneration,
}

impl GlyphShaper for ProfileShaper {
    fn resource_generation(&self) -> GlyphResourceGeneration {
        self.generation
    }

    fn shape_run(&mut self, request: TextRunShapeRequest<'_>) -> ShapedRun {
        ShapedRun::characters(request, |character, style| {
            let key = (character, style.font_size.to_bits());
            let next = GlyphHandle(self.glyphs.len() as u32);
            let handle = *self.glyphs.entry(key).or_insert(next);
            let size = style.font_size;
            let advance = size * 0.5;
            let metrics = FontMetrics { ascent: size * 0.75, descent: size * 0.25 };
            ShapedGlyph::new(handle, advance, metrics)
        })
    }
}

#[derive(Default)]
struct Totals {
    source_read: Duration,
    parse_html: Duration,
    build: PreparationTimings,
    shape: Duration,
    layout: Duration,
    failures: usize,
    epubs: usize,
    files: usize,
    stylesheet_cache_entries: usize,
    stylesheet_cache_bytes: usize,
}

#[derive(Default)]
struct WarmTotals {
    initial_update: Duration,
    cached_update: Duration,
    epubs: usize,
    files: usize,
    failures: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ProfileMode {
    Cold,
    Warm,
    Both,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BookCacheMode {
    Off,
    On,
}

impl Totals {
    fn add_build(&mut self, timing: PreparationTimings) {
        self.build.dom += timing.dom;
        self.build.stylesheets += timing.stylesheets;
        self.build.style += timing.style;
        self.build.prepare += timing.prepare;
        self.build.formatting += timing.formatting;
        self.build.text += timing.text;
        self.build.style_details.parse_default_css += timing.style_details.parse_default_css;
        self.build.style_details.parse_author_css += timing.style_details.parse_author_css;
        self.build.style_details.prepare_rules += timing.style_details.prepare_rules;
        self.build.style_details.resolve_styles += timing.style_details.resolve_styles;
        self.build.style_details.selector_index += timing.style_details.selector_index;
        self.build.style_details.resolver_setup += timing.style_details.resolver_setup;
        self.build.style_details.selector_matching += timing.style_details.selector_matching;
        self.build.style_details.cascade += timing.style_details.cascade;
        self.build.style_details.style_store += timing.style_details.style_store;
    }
}

fn main() {
    let (mode, book_cache_mode, root) = parse_arguments();
    let mut epub_files = Vec::new();
    collect_epub_files(&root, &mut epub_files);
    epub_files.sort();
    assert!(!epub_files.is_empty(), "no EPUB files found under {}", root.display());

    if mode != ProfileMode::Warm {
        let mut totals = Totals::default();
        for epub_path in &epub_files {
            totals.epubs += 1;
            let book = BookSource::from_reader(BookSourceFormat::Epub, fs::File::open(epub_path).expect("failed to open EPUB")).expect("failed to parse EPUB");
            let provider = book.provider.clone();
            let stylesheet_cache = (book_cache_mode == BookCacheMode::On).then(BookStylesheetCache::default);
            let mut chapters = book.document_uris().to_vec();
            chapters.sort();
            for uri in chapters {
                match profile_file(provider.clone(), &uri, stylesheet_cache.as_ref(), &mut totals) {
                    Ok(()) => totals.files += 1,
                    Err(error) => {
                        totals.failures += 1;
                        eprintln!("{}::{uri}: {error}", epub_path.display());
                    }
                }
            }
            if let Some(cache) = stylesheet_cache {
                let stats = cache.stats();
                totals.stylesheet_cache_entries += stats.entries;
                totals.stylesheet_cache_bytes += stats.bytes;
            }
        }
        print_cold_totals(&totals);
        if totals.failures != 0 {
            std::process::exit(1);
        }
    }

    if mode != ProfileMode::Cold {
        let mut totals = WarmTotals::default();
        for epub_path in &epub_files {
            totals.epubs += 1;
            let book = BookSource::from_reader(BookSourceFormat::Epub, fs::File::open(epub_path).expect("failed to open EPUB")).expect("failed to parse EPUB");
            let provider = book.provider.clone();
            let mut chapters = book.document_uris().to_vec();
            chapters.sort();
            for uri in chapters {
                match profile_warm_file(provider.clone(), &uri, &mut totals) {
                    Ok(()) => totals.files += 1,
                    Err(error) => {
                        totals.failures += 1;
                        eprintln!("{}::{uri}: {error}", epub_path.display());
                    }
                }
            }
        }
        println!("\n=== html-pipeline warm session profile ===");
        println!("EPUBs: {}  chapters: {}  failures: {}", totals.epubs, totals.files, totals.failures);
        print_timing("initial session update", totals.initial_update, totals.epubs);
        print_timing("cached session update", totals.cached_update, totals.epubs);
        if totals.failures != 0 {
            std::process::exit(1);
        }
    }
}

fn parse_arguments() -> (ProfileMode, BookCacheMode, PathBuf) {
    let mut mode = ProfileMode::Cold;
    let mut book_cache_mode = BookCacheMode::Off;
    let mut root = None;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--mode" => match arguments.next().as_deref() {
                Some("cold") => mode = ProfileMode::Cold,
                Some("warm") => mode = ProfileMode::Warm,
                Some("both") => mode = ProfileMode::Both,
                _ => panic!("--mode must be cold, warm, or both"),
            },
            "--book-cache" => match arguments.next().as_deref() {
                Some("off") => book_cache_mode = BookCacheMode::Off,
                Some("on") => book_cache_mode = BookCacheMode::On,
                _ => panic!("--book-cache must be on or off"),
            },
            "--help" | "-h" => {
                println!("Usage: pipeline_profile [--mode cold|warm|both] [--book-cache on|off] [TestData directory]");
                std::process::exit(0);
            }
            _ if root.is_none() => root = Some(PathBuf::from(argument)),
            _ => panic!("unexpected argument; usage: pipeline_profile [--mode cold|warm|both] [--book-cache on|off] [TestData directory]"),
        }
    }
    (mode, book_cache_mode, root.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../TestData")))
}

fn print_cold_totals(totals: &Totals) {
    println!("\n=== html-pipeline profile ===");
    println!("EPUBs: {}  chapters: {}  failures: {}", totals.epubs, totals.files, totals.failures);
    if totals.stylesheet_cache_entries != 0 {
        println!("book stylesheet cache: {} entries, {:.1} KiB", totals.stylesheet_cache_entries, totals.stylesheet_cache_bytes as f64 / 1024.0);
    }
    print_timing("source read", totals.source_read, totals.epubs);
    print_timing("parse HTML", totals.parse_html, totals.epubs);
    print_timing("DOM build", totals.build.dom, totals.epubs);
    print_timing("default CSS parse", totals.build.style_details.parse_default_css, totals.epubs);
    print_timing("author CSS parse", totals.build.style_details.parse_author_css, totals.epubs);
    print_timing("stylesheets", totals.build.stylesheets, totals.epubs);
    print_timing("style rule prepare", totals.build.style_details.prepare_rules, totals.epubs);
    print_timing("style resolution", totals.build.style, totals.epubs);
    print_timing("  selector index", totals.build.style_details.selector_index, totals.epubs);
    print_timing("  resolver setup", totals.build.style_details.resolver_setup, totals.epubs);
    print_timing("  selector matching", totals.build.style_details.selector_matching, totals.epubs);
    print_timing("  cascade", totals.build.style_details.cascade, totals.epubs);
    print_timing("  style interning", totals.build.style_details.style_store, totals.epubs);
    print_timing("formatting prepare", totals.build.formatting, totals.epubs);
    print_timing("logical text prepare", totals.build.text, totals.epubs);
    print_timing("preparation total", totals.build.prepare, totals.epubs);
    print_timing("glyph shaping", totals.shape, totals.epubs);
    print_timing("layout total", totals.layout, totals.epubs);
}

fn profile_file(provider: Arc<dyn ResourceProvider>, uri: &str, stylesheet_cache: Option<&BookStylesheetCache>, totals: &mut Totals) -> Result<(), String> {
    let read_started = Instant::now();
    let html = provider.read_string(uri).map_err(|error| error.to_string())?;
    totals.source_read += read_started.elapsed();

    let parse_started = Instant::now();
    let parsed = parse_html_document(&html);
    totals.parse_html += parse_started.elapsed();

    let mut factory = DocumentFactory::new();
    if let Some(stylesheet_cache) = stylesheet_cache {
        factory.set_book_stylesheet_cache(stylesheet_cache.clone());
    }
    let (prepared, build_timing) = factory.with_resources(ResourceContext::new(provider.as_ref(), uri)).build_pipeline_from_parsed_with_timings(&parsed, &[]);
    totals.add_build(build_timing);

    let mut shaper = ProfileShaper::default();
    let mut resources = GlyphResourceStore::new(shaper.resource_generation());
    let shape_started = Instant::now();
    let shaped = prepared.shape(&mut shaper, &mut resources).map_err(|error| error.to_string())?;
    totals.shape += shape_started.elapsed();

    let layout_started = Instant::now();
    let constraints = LayoutConstraints::new(600.0, 16.0).map_err(|error| error.to_string())?;
    let _document = shaped.layout(LayoutRequest::new(constraints), &mut shaper, &mut resources).map_err(|error| error.to_string())?;
    totals.layout += layout_started.elapsed();
    Ok(())
}

fn profile_warm_file(provider: Arc<dyn ResourceProvider>, uri: &str, totals: &mut WarmTotals) -> Result<(), String> {
    let html = provider.read_string(uri).map_err(|error| error.to_string())?;
    let inputs = PipelineInputs::new(html.into(), html_pipeline::MarkupSyntax::from_uri(uri), uri.to_owned(), StyleEnvironment::default(), html_pipeline::engine::LayoutConstraints::new(600.0, 16.0).unwrap());
    let mut session = PipelineSession::new(provider);
    let mut shaper = ProfileShaper::default();
    let started = Instant::now();
    session.update(inputs.clone(), &mut shaper).map_err(|error| error.to_string())?;
    totals.initial_update += started.elapsed();
    let started = Instant::now();
    session.update(inputs, &mut shaper).map_err(|error| error.to_string())?;
    totals.cached_update += started.elapsed();
    Ok(())
}

fn collect_epub_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_epub_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("epub")) {
            files.push(path);
        }
    }
}

fn print_timing(name: &str, duration: Duration, epubs: usize) {
    let per_epub = if epubs == 0 { 0.0 } else { duration.as_secs_f64() * 1_000.0 / epubs as f64 };
    println!("{name:<24} {:>10.3} ms total  {per_epub:>8.3} ms/EPUB", duration.as_secs_f64() * 1_000.0);
}

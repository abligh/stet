// stet - A PostScript Interpreter
// Copyright (c) 2026 Scott Bowman
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The limits a host sets on a whole job: the bytes it holds, the pages
//! already sent among them, and the pages it sends.

#![cfg(feature = "pdf-output")]

use stet::Interpreter;

/// A page of `n` marks.
fn marks(n: usize) -> String {
    format!("{n} {{ 0 0 10 10 rectfill }} repeat showpage\n")
}

fn run(job: &str, bytes: Option<usize>, pages: Option<usize>) -> Result<Vec<u8>, String> {
    let mut builder = Interpreter::builder();
    if let Some(bytes) = bytes {
        builder = builder.max_job_bytes(bytes);
    }
    if let Some(pages) = pages {
        builder = builder.max_job_pages(pages);
    }
    let mut interp = builder.build();
    interp
        .render_to_pdf(format!("%!PS\n{job}").as_bytes(), 72.0)
        .map_err(|e| e.to_string())
}

#[test]
fn pages_already_sent_count_towards_the_job() {
    let limit = Some(32 << 20);
    assert!(run(&marks(5_000), limit, None).is_ok());
    let many = run(&format!("{{ {} }} loop", marks(5_000)), limit, None);
    assert!(many.unwrap_err().contains("VMerror"));
}

#[test]
fn captured_pages_count_towards_the_job() {
    let mut interp = Interpreter::builder().max_job_bytes(32 << 20).build();
    let mut pages = |job: String| {
        (interp.render_to_display_list(job.as_bytes(), 72.0))
            .map(|pages| pages.len())
            .map_err(|e| e.to_string())
    };
    assert_eq!(pages(format!("%!PS\n{}", marks(5_000))), Ok(1));
    let many = pages(format!("%!PS\n{{ {} }} loop", marks(5_000)));
    assert!(many.unwrap_err().contains("VMerror"));
    // The limit is the job's: the next one starts afresh.
    assert_eq!(pages(format!("%!PS\n{}", marks(5_000))), Ok(1));
}

#[test]
fn a_new_interpreter_has_no_limit() {
    let mut interp = Interpreter::new();
    let ctx = interp.context();
    assert_eq!((ctx.max_job_bytes, ctx.max_job_pages), (None, None));
    // What it holds before any job, which `max_job_bytes` counts.
    assert!(ctx.job_bytes() < 4 << 20, "{}", ctx.job_bytes());
}

#[test]
fn a_book_of_text_is_far_inside_a_limit_its_outlines_would_pass() {
    // 200,000 letters: at 1.5 KB for each one's outline, 300 MB.
    let line = "(a line of ordinary text, of about eighty letters as a page of a book has) show";
    let job = format!(
        "/Helvetica findfont 9 scalefont setfont\n\
         50 {{ 50 {{ 9 9 moveto {line} }} repeat showpage }} repeat\n"
    );
    let pdf = run(&job, Some(64 << 20), None).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
}

#[test]
fn no_program_sets_the_page_count_back() {
    let sent = |job: &str| run(job, None, Some(20));
    assert!(sent("20 { showpage } repeat").is_ok());
    // A new output device starts `PageCount` again, not the job's count.
    for endless in [
        "{ showpage } loop",
        "{ copypage } loop",
        "{ << /OutputDevice /png >> setpagedevice showpage \
           << /OutputDevice /pdf >> setpagedevice showpage } loop",
    ] {
        let refused = sent(endless).unwrap_err();
        assert!(refused.contains("limitcheck"), "{endless}: {refused}");
    }
    // Each job counts its own.
    let mut interp = Interpreter::new();
    interp.context().max_job_pages = Some(20);
    for _ in 0..3 {
        assert!(
            interp
                .render_to_pdf(b"%!PS\n15 { showpage } repeat", 72.0)
                .is_ok()
        );
        assert_eq!(interp.context().job_pages, 15);
    }
}

#[test]
fn a_long_string_shown_at_once_stops_at_the_page_limit() {
    let mut interp = Interpreter::new();
    interp.context().max_page_bytes = Some(8 << 20);
    let job = "%!PS\n/Helvetica findfont 9 scalefont setfont /s 200000 string def \
               0 1 199999 { s exch 97 put } for 0 0 moveto s show showpage\n";
    let refused = interp.render_to_pdf(job.as_bytes(), 72.0).unwrap_err();
    assert!(refused.to_string().contains("VMerror"), "{refused}");
    assert!(interp.context().page_bytes() < 16 << 20);
}

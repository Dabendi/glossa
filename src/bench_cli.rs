//! Reproducible CLI benchmark subcommands for apples-to-apples Rust vs Python comparison.

use std::path::Path;
use std::time::Instant;

use serde_json::json;

use crate::config::load_config;
use crate::lang::{detect_language, is_dictionary_query, resolve_language_pair};
use crate::models::{LangCode, LanguagePair, RgbaImageData};
use crate::platform::clipboard::image_fingerprint;
use crate::platform::ocr::{clean_ocr_lines, preprocess_rgba_image, WindowsOcrEngine};
use crate::providers::deepseek::{parse_sse_line, DeepSeekTranslator};
use crate::providers::youdao::{
    parse_jsonapi_response, parse_mobile_translate_html, YoudaoTranslator,
};

pub fn run_bench_cli(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("Usage: glossa-rs --bench <core-cpu|ocr|live-net|core-startup> [args...]");
        return 2;
    }

    match args[0].as_str() {
        "core-startup" => bench_core_startup(),
        "core-cpu" => {
            let fixture_path = args.get(1).map(|s| s.as_str()).unwrap_or("");
            bench_core_cpu(fixture_path)
        }
        "ocr" => {
            if args.len() < 3 {
                eprintln!("Usage: glossa-rs --bench ocr <en_png> <zh_png> [dark_png]");
                return 2;
            }
            bench_ocr(&args[1..])
        }
        "live-net" => bench_live_net(),
        other => {
            eprintln!("Unknown bench subcommand: {other}");
            2
        }
    }
}

fn bench_core_startup() -> i32 {
    let t0 = Instant::now();
    let cfg = load_config(None, None);
    let _pair = resolve_language_pair("serendipity", LangCode::Auto, LangCode::Auto);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "{}",
        json!({
            "ok": true,
            "theme": cfg.theme.as_str(),
            "model": cfg.deepseek_model,
            "init_ms": elapsed_ms,
        })
    );
    0
}

fn bench_core_cpu(fixture_path: &str) -> i32 {
    let raw = match std::fs::read_to_string(fixture_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to read fixture {fixture_path}: {e}");
            return 1;
        }
    };
    let fixture: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Invalid JSON fixture: {e}");
            return 1;
        }
    };

    let queries: Vec<String> = fixture["queries"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let jsonapi_sample = &fixture["jsonapi_sample"];
    let html_sample = fixture["mobile_html_sample"].as_str().unwrap_or("");
    let sse_lines: Vec<String> = fixture["sse_lines"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let ocr_zh: Vec<String> = fixture["ocr_zh_lines"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let ocr_en: Vec<String> = fixture["ocr_en_lines"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();

    let lang_iters = fixture["lang_iters"].as_u64().unwrap_or(5000);
    let parse_iters = fixture["parse_iters"].as_u64().unwrap_or(2000);
    let ocr_clean_iters = fixture["ocr_clean_iters"].as_u64().unwrap_or(5000);
    let img_iters = fixture["img_iters"].as_u64().unwrap_or(30);

    // 1. Language detection + pair resolution + dictionary query classification
    let t0 = Instant::now();
    let mut lang_checksum: u64 = 0;
    for _ in 0..lang_iters {
        for q in &queries {
            let l = detect_language(q);
            let p = resolve_language_pair(q, LangCode::Auto, LangCode::Auto);
            let d = is_dictionary_query(q);
            lang_checksum = lang_checksum
                .wrapping_add(if l == LangCode::Zh { 1 } else { 2 })
                .wrapping_add(if p.target == LangCode::En { 3 } else { 4 })
                .wrapping_add(if d { 5 } else { 0 });
        }
    }
    let lang_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // 2. Youdao JSONAPI parsing
    let en_zh = LanguagePair::new(LangCode::En, LangCode::Zh);
    let t1 = Instant::now();
    let mut json_checksum: usize = 0;
    for _ in 0..parse_iters {
        let r = parse_jsonapi_response("serendipity", jsonapi_sample, en_zh);
        json_checksum = json_checksum
            .wrapping_add(r.definitions.len())
            .wrapping_add(r.examples.len())
            .wrapping_add(r.web_translations.len());
    }
    let jsonapi_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // 3. Youdao mobile HTML parsing
    let t2 = Instant::now();
    let mut html_checksum: usize = 0;
    for _ in 0..parse_iters {
        let s = parse_mobile_translate_html(html_sample);
        html_checksum = html_checksum.wrapping_add(s.chars().count());
    }
    let html_ms = t2.elapsed().as_secs_f64() * 1000.0;

    // 4. DeepSeek SSE line parsing
    let t3 = Instant::now();
    let mut sse_checksum: usize = 0;
    for _ in 0..parse_iters {
        for line in &sse_lines {
            if let crate::providers::deepseek::SseEvent::Delta(d) = parse_sse_line(line) {
                sse_checksum = sse_checksum.wrapping_add(d.chars().count());
            }
        }
    }
    let sse_ms = t3.elapsed().as_secs_f64() * 1000.0;

    // 5. OCR bilingual line cleaning
    let t4 = Instant::now();
    let mut ocr_clean_checksum: usize = 0;
    for _ in 0..ocr_clean_iters {
        let a = clean_ocr_lines(&ocr_zh, &ocr_en);
        let b = clean_ocr_lines(&[], &ocr_en);
        ocr_clean_checksum = ocr_clean_checksum
            .wrapping_add(a.chars().count())
            .wrapping_add(b.chars().count());
    }
    let ocr_clean_ms = t4.elapsed().as_secs_f64() * 1000.0;

    // 6. Image preprocessing (400x120 -> 2x upscale + 16px pad) & SHA-256 fingerprint (1920x1080)
    let small_img = make_synthetic_rgba(400, 120);
    let large_img = make_synthetic_rgba(1920, 1080);

    let t5 = Instant::now();
    let mut img_prep_checksum: usize = 0;
    for _ in 0..img_iters {
        let out = preprocess_rgba_image(&small_img);
        img_prep_checksum = img_prep_checksum.wrapping_add(out.pixels.len());
    }
    let img_prep_ms = t5.elapsed().as_secs_f64() * 1000.0;

    let t6 = Instant::now();
    let mut fp_checksum: usize = 0;
    for _ in 0..(img_iters * 10) {
        let fp = image_fingerprint(&large_img);
        fp_checksum = fp_checksum.wrapping_add(fp.len());
    }
    let img_fp_ms = t6.elapsed().as_secs_f64() * 1000.0;

    println!(
        "{}",
        json!({
            "lang_ms": lang_ms,
            "lang_checksum": lang_checksum,
            "jsonapi_ms": jsonapi_ms,
            "json_checksum": json_checksum,
            "html_ms": html_ms,
            "html_checksum": html_checksum,
            "sse_ms": sse_ms,
            "sse_checksum": sse_checksum,
            "ocr_clean_ms": ocr_clean_ms,
            "ocr_clean_checksum": ocr_clean_checksum,
            "img_prep_ms": img_prep_ms,
            "img_prep_checksum": img_prep_checksum,
            "img_fp_ms": img_fp_ms,
            "img_fp_checksum": fp_checksum,
        })
    );
    0
}

fn make_synthetic_rgba(w: u32, h: u32) -> RgbaImageData {
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) as usize) * 4;
            pixels[idx] = ((x * 7 + y * 3) & 0xFF) as u8;
            pixels[idx + 1] = ((x * 5 + y * 11) & 0xFF) as u8;
            pixels[idx + 2] = ((x * 13 + y * 2) & 0xFF) as u8;
            pixels[idx + 3] = 255;
        }
    }
    RgbaImageData::new(w, h, pixels)
}

fn bench_ocr(paths: &[String]) -> i32 {
    let t_init = Instant::now();
    let engine = WindowsOcrEngine::new();
    let init_ms = t_init.elapsed().as_secs_f64() * 1000.0;

    // Cold first call
    let t_cold = Instant::now();
    let r0 = engine.recognize_path(Path::new(&paths[0]));
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;

    // Warm calls
    let mut warm_runs = Vec::new();
    for p in &paths[1..] {
        let bytes = std::fs::read(p).unwrap_or_default();
        let t = Instant::now();
        let r = engine.recognize_png_bytes(&bytes);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        warm_runs.push(json!({
            "path": p,
            "ms": ms,
            "text": r.text,
            "error": r.error,
        }));
    }

    // Also measure 5 warm repeats on first image bytes
    let first_bytes = std::fs::read(&paths[0]).unwrap_or_default();
    let mut repeat_ms = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let _ = engine.recognize_png_bytes(&first_bytes);
        repeat_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    engine.close();
    println!(
        "{}",
        json!({
            "init_ms": init_ms,
            "cold_ms": cold_ms,
            "cold_text": r0.text,
            "cold_error": r0.error,
            "warm_runs": warm_runs,
            "warm_5x_ms": repeat_ms,
        })
    );
    0
}

fn bench_live_net() -> i32 {
    let cfg = load_config(None, None);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let output = rt.block_on(async move {
        let yd = YoudaoTranslator::new(cfg.youdao_app_key.clone(), cfg.youdao_app_secret.clone(), 8);
        let ds = DeepSeekTranslator::new(
            cfg.deepseek_api_key.clone(),
            cfg.deepseek_base_url.clone(),
            cfg.deepseek_model.clone(),
            20,
        );

        let pair_en = LanguagePair::new(LangCode::En, LangCode::Zh);
        let pair_zh = LanguagePair::new(LangCode::Zh, LangCode::En);

        let t_yd1 = Instant::now();
        let yd_en = yd.lookup("serendipity", pair_en, None).await;
        let yd_en_ms = t_yd1.elapsed().as_secs_f64() * 1000.0;

        let t_yd2 = Instant::now();
        let yd_zh = yd.lookup("人工智能", pair_zh, None).await;
        let yd_zh_ms = t_yd2.elapsed().as_secs_f64() * 1000.0;

        let t_ds = Instant::now();
        let mut ttft_ms: Option<f64> = None;
        let ds_res = ds
            .translate_stream(
                "Lightweight and fast Windows desktop translator.",
                pair_en,
                Some(|_chunk: &str| {
                    if ttft_ms.is_none() {
                        ttft_ms = Some(t_ds.elapsed().as_secs_f64() * 1000.0);
                    }
                }),
                None,
            )
            .await;
        let ds_total_ms = t_ds.elapsed().as_secs_f64() * 1000.0;

        json!({
            "youdao_en_ms": yd_en_ms,
            "youdao_en_ok": yd_en.error.is_none() && !yd_en.definitions.is_empty(),
            "youdao_zh_ms": yd_zh_ms,
            "youdao_zh_ok": yd_zh.error.is_none() && (!yd_zh.definitions.is_empty() || !yd_zh.sentence_translation.is_empty()),
            "deepseek_ttft_ms": ttft_ms,
            "deepseek_total_ms": ds_total_ms,
            "deepseek_ok": ds_res.error.is_none() && !ds_res.translation.is_empty(),
        })
    });

    println!("{output}");
    0
}

//! Native LLM-only batch planner and translator bridge over `StylesAndFormulasIrDocument`.
use crate::{
    callbacks::{self, CancelFlag, ProgressError, PythonService, Recorder},
    font_mapper::FontMapperHandle,
    translation_service::TranslatorPoolPair,
};
use super::ordinary::{self as ordinary, RegexService};
use babeldoc_ir::{
    IneligibleReason, ParagraphTranslationOutcome, PassthroughReason, SkipTranslationReason,
    StylesAndFormulasIrDocument, StylesAndFormulasParagraph, TranslationFailureKind,
    TranslationIrDocument, TranslationParagraph, TranslationParagraphContent, TranslationPath,
};
use babeldoc_pipeline_stages::{
    ProgressReporter,
    runtime::shared_context::SharedContextRoot,
    translation::{
        llm_only as stage, regions,
        ordinary::{
            self as ordinary_stage, PlaceholderRegex, build_passthrough_outcome,
            build_skipped_translation_outcome, build_translated_outcome,
            classify_passthrough_reason,
        },
        split_paragraphs,
        token_count::count_tokens,
    },
};
use pyo3::{
    exceptions::PyTypeError,
    prelude::*,
    types::{PyDict, PyTuple},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// How often one paragraph is translated on its own before its original text is kept.
const FORMULA_ATTEMPTS: usize = 3;
const LOG_TARGET: &str = "babeldoc.format.pdf.document_il.midend.il_translator_llm_only";

#[derive(Clone)]
struct Work {
    batch: stage::BatchPlan,
    jobs: Vec<ordinary::Job>,
    prompt: String,
    title_context: Option<(String, String)>,
    local_title_context: Option<(String, String)>,
    inputs: Vec<String>,
    prepare_error: Option<String>,
    admitted: Arc<AtomicBool>,
    tracker_group: usize,
    skipped_count: usize,
}

#[derive(Clone)]
struct Output {
    job: ordinary::Job,
    input: ordinary_stage::TranslateInput,
    text: String,
    fallback: bool,
    /// The original text, because every translation lost a formula.
    kept_original: bool,
    fallback_prompt: Option<String>,
    tracker_kind: stage::GroupKind,
    tracker_group: usize,
    tracker_index: usize,
}

enum PoolBOutcome {
    Done(Option<Output>),
    PythonError {
        page: usize,
        paragraph: usize,
        message: String,
    },
}

struct FallbackRequest {
    input: ordinary_stage::TranslateInput,
    text: String,
    formula_hint: Option<String>,
    paragraph_token_count: usize,
}

enum ScheduledWork {
    Checkpoint,
    Batch(Work),
}

fn py_error(error: impl std::fmt::Display) -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err(error.to_string())
}

pub(crate) enum AppliedLlmParagraph {
    Translated {
        content: Vec<TranslationParagraphContent>,
        normalized_text: String,
        outcome: ParagraphTranslationOutcome,
    },
    Passthrough(PassthroughReason),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_llm_output(
    src_para: &StylesAndFormulasParagraph,
    input: &ordinary_stage::TranslateInput,
    output_text: &str,
    fallback: bool,
    fallback_prompt: Option<String>,
    regex_service: &Bound<'_, PyAny>,
    hallucination_ids: &[u64],
    slot: &mut ordinary_stage::ParagraphTracking,
) -> PyResult<AppliedLlmParagraph> {
    let built = ordinary::parse_and_build_llm_output(
        src_para.content(),
        *src_para.style(),
        input,
        output_text,
        regex_service,
        hallucination_ids,
    )?;
    let translation_unchanged =
        ordinary::response_matches_input(&built.normalized_text, &input.text);
    let placeholder_full_match = built.full_match || translation_unchanged;
    slot.output = Some(built.normalized_text.clone());
    slot.removed_hallucinated_placeholders = built.removed;
    if fallback {
        slot.llm_translate_trackers
            .push(ordinary_stage::LlmTracking {
                input: fallback_prompt.unwrap_or_default(),
                output: output_text.to_owned(),
                placeholder_full_match,
                ..Default::default()
            });
    } else if let Some(last) = slot.llm_translate_trackers.last_mut() {
        last.placeholder_full_match = placeholder_full_match;
    }
    if let Some(reason) = classify_passthrough_reason(
        &built.content,
        translation_unchanged,
        TranslationPath::LlmOnly,
    ) {
        Ok(AppliedLlmParagraph::Passthrough(reason))
    } else {
        let outcome =
            build_translated_outcome(src_para.content(), &built.content, TranslationPath::LlmOnly);
        Ok(AppliedLlmParagraph::Translated {
            content: built.content,
            normalized_text: built.normalized_text,
            outcome,
        })
    }
}

pub(crate) fn materialize_applied_paragraph(
    mut src_para: StylesAndFormulasParagraph,
    applied: AppliedLlmParagraph,
) -> TranslationParagraph {
    match applied {
        AppliedLlmParagraph::Translated {
            content,
            normalized_text,
            outcome,
        } => {
            let source_content =
                ordinary::sf_content_to_tr_content(std::mem::take(src_para.content_mut()));
            let mut tr_para = src_para.into_translation(content, source_content, outcome);
            tr_para.set_unicode(Some(normalized_text));
            tr_para
        }
        AppliedLlmParagraph::Passthrough(reason) => {
            let outcome = build_passthrough_outcome(src_para.content(), reason);
            let content =
                ordinary::sf_content_to_tr_content(std::mem::take(src_para.content_mut()));
            src_para.into_translation(content, Vec::new(), outcome)
        }
    }
}

fn fallback_request(
    job: &ordinary::Job,
    include_formula_hint: bool,
    batch_failed: bool,
) -> Option<FallbackRequest> {
    let input = job.fallback_input.clone()?;
    let paragraph_token_text = if batch_failed {
        &job.tracker_unicode
    } else {
        &job.text
    };
    Some(FallbackRequest {
        text: input.text.clone(),
        formula_hint: include_formula_hint
            .then(|| ordinary::formula_hint(&input))
            .flatten(),
        // A batch-level exception restores paragraph.unicode before counting;
        // an item-level response fallback counts it before the restore.
        paragraph_token_count: count_tokens(paragraph_token_text),
        input,
    })
}

fn request_args(
    py: Python<'_>,
    text: &str,
    count: usize,
    json_mode: bool,
) -> PyResult<(Py<PyTuple>, Py<PyDict>)> {
    let args = PyTuple::new(py, [text])?.unbind();
    let params = PyDict::new(py);
    params.set_item("paragraph_token_count", count)?;
    if json_mode {
        params.set_item("request_json_mode", true)?;
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("rate_limit_params", params)?;
    Ok((args, kwargs.unbind()))
}

/// Tells the configuration which paragraphs keep their original text. It raises an exception
/// when so many requests failed that the result is not a translation.
fn report_untranslated(
    py: Python<'_>,
    config: &Bound<'_, PyAny>,
    document: &StylesAndFormulasIrDocument,
    outputs: &[Output],
    errors: &HashMap<(usize, usize), String>,
    jobs: &HashMap<(usize, usize), ordinary::Job>,
) -> PyResult<()> {
    let start_page = config
        .getattr(pyo3::intern!(py, "part_start_page"))?
        .extract::<u32>()?;
    let page_number = |page: usize| start_page + document.pages()[page].page_number().0 + 1;
    let requested = outputs
        .iter()
        .map(|output| ((output.job.page, output.job.paragraph), &output.job))
        .collect::<HashMap<_, _>>();
    let translated_chars: usize = requested
        .values()
        .map(|job| job.tracker_unicode.chars().count())
        .sum();
    let mut failed = errors.keys().copied().collect::<Vec<_>>();
    failed.sort_unstable();
    let failed_chars: usize = failed
        .iter()
        .filter_map(|key| jobs.get(key))
        .map(|job| job.tracker_unicode.chars().count())
        .sum();
    let failed_pages = failed.iter().map(|key| page_number(key.0)).collect::<Vec<_>>();
    let mut kept_pages = outputs
        .iter()
        .filter(|output| output.kept_original)
        .map(|output| page_number(output.job.page))
        .collect::<Vec<_>>();
    kept_pages.sort_unstable();
    let reason = failed.first().map_or("", |key| errors[key].as_str());
    config
        .getattr(pyo3::intern!(py, "untranslated"))?
        .call_method1(
            "add",
            (
                translated_chars + failed_chars,
                failed_chars,
                failed_pages,
                kept_pages,
                reason,
            ),
        )?;
    Ok(())
}

fn pages_and_jobs(
    document: &StylesAndFormulasIrDocument,
    root: &SharedContextRoot,
    translator: &Bound<'_, PyAny>,
    patterns: &ordinary_stage::PlaceholderPatterns,
    allow_rich: bool,
    min_text_length: usize,
    mapper: &FontMapperHandle,
    translate_figures: bool,
) -> PyResult<(
    Vec<Vec<stage::ParagraphFacts>>,
    Vec<ordinary::Job>,
    Vec<usize>,
    Vec<(u32, u32, String)>,
)> {
    let mut regex = RegexService {
        service: translator.clone(),
    };
    let (jobs, page_lengths, _) = ordinary::collect(
        document,
        root,
        translator,
        &mut regex,
        patterns,
        allow_rich,
        min_text_length,
        true,
        mapper,
    )?;
    let mut pages = page_lengths
        .iter()
        .map(|length| vec![None; *length])
        .collect::<Vec<Vec<Option<stage::ParagraphFacts>>>>();
    for job in &jobs {
        let page = &document.pages()[job.page];
        let region = regions::region_of(
            page.layouts(),
            job.layout_label.as_deref(),
            *page.paragraphs()[job.paragraph].bounding_box(),
            &job.text,
        );
        pages[job.page][job.paragraph] = Some(stage::ParagraphFacts {
            debug_id: job.debug_id.clone(),
            unicode: job.unicode_present.then(|| job.text.clone()),
            layout_label: job.layout_label.clone(),
            cid: job.cid,
            pure_numeric: job.pure_numeric,
            placeholder_only: job.placeholder_only,
            invisible_metadata: job.invisible_metadata,
            box_y2: job.box_y2,
            title: job.title_paragraph,
            region: region.filter(|r| !(translate_figures && *r == regions::Region::Figure)),
        });
    }
    // What each paragraph is, for `paragraphs.json`.
    let kinds = jobs
        .iter()
        .map(|job| {
            let page = &document.pages()[job.page];
            let kind = match pages[job.page][job.paragraph].as_ref()?.region {
                Some(regions::Region::Table { .. }) => "table",
                Some(regions::Region::Figure) => "figure",
                None => job.layout_label.as_deref().unwrap_or_default(),
            };
            let id = page.paragraphs()[job.paragraph].id().0;
            Some((page.page_number().0, id, kind.to_owned()))
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    let facts = pages
        .into_iter()
        .map(|page| {
            page.into_iter()
                .map(|value| value.unwrap_or_default())
                .collect()
        })
        .collect();
    Ok((facts, jobs, page_lengths, kinds))
}

fn role_block(custom_prompt: Option<&str>, lang_out: &str) -> String {
    if let Some(prompt) = custom_prompt.filter(|value| !value.trim().is_empty()) {
        let mut value = prompt.trim().to_owned();
        if !value.contains("Follow all rules strictly.") {
            if !value.ends_with('\n') {
                value.push('\n');
            }
            value.push_str("Follow all rules strictly.");
        }
        value
    } else {
        format!(
            "You are a professional {lang_out} native translator who needs to fluently translate text into {lang_out}.\n\nFollow all rules strictly."
        )
    }
}

/// Run a complete LLM-only stage on `StylesAndFormulasIrDocument -> TranslationIrDocument`.
#[allow(clippy::too_many_arguments)]
pub fn process(
    py: Python<'_>,
    mut document: StylesAndFormulasIrDocument,
    config: &Bound<'_, PyAny>,
    shared_context: &Bound<'_, PyAny>,
    mapper: &FontMapperHandle,
    dispatcher_a: Py<PyAny>,
    dispatcher_b: Py<PyAny>,
    translator_service: Py<PyAny>,
    flag: CancelFlag,
    monitor: Py<PyAny>,
) -> PyResult<(TranslationIrDocument, (usize, usize, usize))> {
    let _native_mapper = &mapper.mapper;
    let root = crate::shared_context::root_from_handle(shared_context)?;
    let initial_first = root.first_paragraph().map(|title| {
        (
            title.debug_id.unwrap_or_default(),
            ordinary::title_hint_text(title.unicode),
        )
    });
    let initial_recent = root.recent_title_paragraph().map(|title| {
        (
            title.debug_id.unwrap_or_default(),
            ordinary::title_hint_text(title.unicode),
        )
    });
    let translator = translator_service.bind(py).clone();
    translator.call_method0("probe_il_translator")?;
    let formula = ordinary::legacy_pattern(&translator, "get_formular_placeholder")?;
    let left = ordinary::legacy_pattern(&translator, "get_rich_text_left_placeholder")?;
    let right = ordinary::legacy_pattern(&translator, "get_rich_text_right_placeholder")?;
    let patterns = ordinary_stage::PlaceholderPatterns {
        formula,
        rich_left: left,
        rich_right: right,
    };
    let supports_llm = translator
        .call_method0("probe_il_translator")?
        .extract::<bool>()?;
    if !supports_llm {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "LLM translator not supported",
        ));
    }
    let disable_rich = config
        .getattr("disable_rich_text_translate")?
        .extract::<bool>()?;
    let translate_figures = config.getattr("translate_figure_text")?.extract::<bool>()?;
    let min_length = config.getattr("min_text_length")?.extract::<usize>()?;
    let (facts, mut jobs, page_lengths, kinds) = pages_and_jobs(
        &document,
        &root,
        &translator,
        &patterns,
        !disable_rich,
        min_length,
        mapper,
        translate_figures,
    )?;
    config
        .getattr("text_places")?
        .call_method1("add_kinds", (config.getattr("part_start_page")?, kinds))?;
    let first_title = jobs.iter().find(|job| job.title_paragraph).map(|job| {
        (
            job.debug_id.clone().unwrap_or_default(),
            ordinary::title_hint_text(job.unicode_present.then(|| job.text.clone())),
        )
    });
    let cross_title = initial_first.or_else(|| first_title.clone());
    let cross_recent = initial_recent.or(first_title);
    let plans = stage::plan_batches(&facts, min_length);
    let cross_page_pairs = plans
        .iter()
        .filter(|plan| plan.kind == stage::GroupKind::CrossPage)
        .flat_map(|plan| plan.paragraphs.windows(2))
        .filter(|pair| pair[0].page != pair[1].page)
        .map(|pair| [(pair[0].page, pair[0].index), (pair[1].page, pair[1].index)])
        .collect::<Vec<_>>();
    let mut regex = RegexService {
        service: translator.clone(),
    };
    ordinary::rebuild_cross_page_inputs(
        &document,
        &mut jobs,
        &cross_page_pairs,
        &translator,
        &mut regex,
        &patterns,
        !disable_rich,
        mapper,
    )?;
    let workers = config
        .getattr("pool_max_workers")?
        .extract::<usize>()?
        .max(1);
    let lang = config.getattr("lang_out")?.extract::<String>()?;
    let custom = config
        .getattr("custom_system_prompt")
        .ok()
        .and_then(|v| v.extract::<String>().ok());
    let formula_hints = config
        .getattr("add_formula_placehold_hint")
        .and_then(|v| v.extract::<bool>())
        .unwrap_or(false);
    let auto_extract = config
        .getattr("auto_extract_glossary")
        .and_then(|v| v.extract::<bool>())
        .unwrap_or(false);
    let glossaries = root.get_glossaries_for_translation(auto_extract);
    let roles = role_block(custom.as_deref(), &lang);
    let mut by_id = HashMap::new();
    for job in jobs {
        by_id.insert((job.page, job.paragraph), job);
    }
    let mut works = Vec::new();
    let mut tracking = stage::DocumentTracking::new(&page_lengths);
    let mut kind_offsets = HashMap::<stage::GroupKind, usize>::new();
    for batch in plans {
        let work_jobs = batch
            .paragraphs
            .iter()
            .filter_map(|id| by_id.get(&(id.page, id.index)).cloned())
            .collect::<Vec<_>>();
        let min_length = stage::shortest_text(batch.kind_of_text, min_length);
        let mut inputs = Vec::new();
        let mut json_items = Vec::new();
        let mut places = Vec::new();
        let mut skipped_count = 0;
        let mut prepare_error = None;
        for job in &work_jobs {
            if let Some(error) = &job.missing_font_style {
                prepare_error = Some(error.key_error_message());
                break;
            }
            let Some(input) = &job.input else {
                skipped_count += 1;
                continue;
            };
            if input.text.chars().count() < min_length {
                skipped_count += 1;
                continue;
            }
            let label = job.layout_label.clone();
            let hint = formula_hints
                .then(|| ordinary::formula_hint(input))
                .flatten();
            inputs.push(input.text.clone());
            json_items.push((input.text.clone(), label, hint));
            places.push(match facts[job.page][job.paragraph].region {
                Some(regions::Region::Table { x, y, .. }) => Some((x, y)),
                Some(regions::Region::Figure) | None => None,
            });
        }
        let serialized = stage::batch_json(&json_items, &places, formula_hints);
        let matching_text = json_items
            .iter()
            .map(|(input, _, _)| input.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let first = work_jobs.first();
        let last = work_jobs.last();
        let (title_value, local_title_value) = if batch.kind == stage::GroupKind::Page {
            (
                first.and_then(|job| job.title.as_ref()),
                last.and_then(|job| job.local_title.as_ref()),
            )
        } else {
            (cross_title.as_ref(), cross_recent.as_ref())
        };
        let title = title_value.map(|(id, text)| (id.as_str(), text.as_str()));
        let local_title = local_title_value.map(|(id, text)| (id.as_str(), text.as_str()));
        let prompt = stage::render_batch_prompt(
            &roles,
            &lang,
            &serialized,
            &matching_text,
            title,
            local_title,
            &glossaries,
            batch.kind_of_text,
        );
        let title_context = title_value.cloned();
        let local_title_context = local_title_value.cloned();
        let group = if batch.kind == stage::GroupKind::Page {
            batch.paragraphs.first().map_or(0, |id| id.page)
        } else {
            let offset = kind_offsets.entry(batch.kind).or_default();
            let result = *offset;
            *offset += 1;
            result
        };
        if batch.kind != stage::GroupKind::Page {
            tracking.new_group(batch.kind, batch.paragraphs.len());
        }
        let admitted = Arc::new(AtomicBool::new(false));
        works.push(Work {
            batch,
            jobs: work_jobs,
            prompt,
            title_context,
            local_title_context,
            inputs,
            prepare_error,
            admitted,
            tracker_group: group,
            skipped_count,
        });
    }
    let mut schedule = Vec::new();
    schedule.push(ScheduledWork::Checkpoint); // process_cross_page_paragraph entry
    schedule.extend(
        works
            .iter()
            .filter(|work| work.batch.kind == stage::GroupKind::CrossPage)
            .cloned()
            .map(ScheduledWork::Batch),
    );
    for page in 0..page_lengths.len() {
        schedule.push(ScheduledWork::Checkpoint); // process_cross_column_paragraph entry
        schedule.extend(
            works
                .iter()
                .filter(|work| {
                    work.batch.kind == stage::GroupKind::CrossColumn
                        && work
                            .batch
                            .paragraphs
                            .first()
                            .is_some_and(|id| id.page == page)
                })
                .cloned()
                .map(ScheduledWork::Batch),
        );
    }
    for page in 0..page_lengths.len() {
        schedule.push(ScheduledWork::Checkpoint); // process_page entry
        schedule.extend(
            works
                .iter()
                .filter(|work| {
                    work.batch.kind == stage::GroupKind::Page
                        && work
                            .batch
                            .paragraphs
                            .first()
                            .is_some_and(|id| id.page == page)
                })
                .cloned()
                .map(ScheduledWork::Batch),
        );
    }
    let planned = works
        .iter()
        .flat_map(|work| work.batch.paragraphs.iter().copied())
        .collect::<HashSet<_>>();
    let pre_skipped = facts
        .iter()
        .enumerate()
        .flat_map(|(page, values)| {
            values
                .iter()
                .enumerate()
                .map(move |(index, value)| (page, index, value))
        })
        .filter(|(page, index, facts)| {
            facts.debug_id.is_some()
                && facts.unicode.is_some()
                && !planned.contains(&stage::ParagraphId {
                    page: *page,
                    index: *index,
                })
        })
        .count();
    let tracking_path = config
        .call_method1("get_working_file_path", ("translate_tracking.json",))?
        .str()?
        .to_str()?
        .to_owned();
    let write_tracking =
        config.getattr("debug")?.extract::<bool>()? || !config.getattr("working_dir")?.is_none();
    let recorder_a = Recorder::for_dispatcher(py, dispatcher_a.bind(py));
    let recorder_b = Recorder::for_dispatcher(py, dispatcher_b.bind(py));
    let a_service = PythonService {
        dispatcher: dispatcher_a,
        recorder: recorder_a,
    };
    let b_service = PythonService {
        dispatcher: dispatcher_b,
        recorder: recorder_b,
    };
    let pool_a = Arc::new(TranslatorPoolPair::new(
        a_service,
        stage::STAGE_NAME,
        workers,
        root.clone(),
    ));
    let pool_b = Arc::new(TranslatorPoolPair::new(
        b_service,
        stage::STAGE_NAME,
        workers,
        root,
    ));
    let translator_for_regex = translator_service.clone_ref(py);
    let counters = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let counters_out = counters.clone();
    let (outputs, pool_b_errors, mut result_tracking) =
        callbacks::run(py, workers, move |runtime, progress_run| {
            let progress = progress_run
                .start(
                    monitor,
                    stage::STAGE_NAME,
                    stage::stage_total(&facts) as u64,
                    Duration::from_millis(30),
                )
                .map_err(ProgressError::into_python)?;
            if pre_skipped > 0 {
                progress
                    .report(pre_skipped as u64, None)
                    .map_err(|error| error.into_python())?;
            }
            let mut result_tracking = tracking;
            let mut outputs = Vec::<Output>::new();
            let mut pool_b_errors = HashMap::<(usize, usize), String>::new();
            let run = runtime.block_on(async {
                // A jobs are all submitted and joined before B is drained; fallback
                // requests are submitted to their independent equal-capacity pool.
                let mut a_tasks = tokio::task::JoinSet::new();
                let mut b_tasks = tokio::task::JoinSet::new();
                let mut by_batch = Vec::new();
                for scheduled in schedule {
                    let work = match scheduled {
                        ScheduledWork::Checkpoint => {
                            flag.checkpoint()?;
                            continue;
                        }
                        ScheduledWork::Batch(work) => work,
                    };
                    if work.inputs.is_empty() {
                        if work.skipped_count > 0 {
                            progress
                                .report(work.skipped_count as u64, None)
                                .map_err(|e| e.into_python())?;
                        }
                        continue;
                    }
                    if let Some(error) = work.prepare_error.clone() {
                        work.admitted.store(true, Ordering::Release);
                        let prompt = work.prompt.clone();
                        let inputs = work.inputs.clone();
                        let id = by_batch.len();
                        a_tasks.spawn(async move {
                            Ok((id, prompt, inputs, Some(Err((error, None)))))
                        });
                        by_batch.push(work);
                        continue;
                    }
                    let admitted = Arc::clone(&work.admitted);
                    let req_flag = flag.clone();
                    let (args, kwargs) = Python::attach(|py| {
                        request_args(py, &work.prompt, work.batch.token_count, true)
                    })?;
                    let pool = Arc::clone(&pool_a);
                    let prompt = work.prompt.clone();
                    let batch = work.batch.clone();
                    let inputs = work.inputs.clone();
                    let id = by_batch.len();
                    a_tasks.spawn(async move {
                        let response = pool
                            .request(
                                "llm_translate",
                                format!("llm-only:{}", batch.id),
                                args,
                                Some(kwargs),
                                1_048_576 - batch.token_count as i64,
                                move || {
                                    if req_flag.is_cancelled() {
                                        return false;
                                    }
                                    admitted.store(true, Ordering::Release);
                                    true
                                },
                            )
                            .await;
                        let value = match response {
                            Ok(Some(value)) => {
                                let raw = Python::attach(|py| {
                                    value
                                        .bind(py)
                                        .str()
                                        .map(|value| value.to_string_lossy().into_owned())
                                });
                                match raw {
                                    Err(error) => {
                                        let message = Python::attach(|py| {
                                            error.value(py).str().map(|message| {
                                                message.to_string_lossy().into_owned()
                                            })
                                        })
                                        .unwrap_or_else(|_| {
                                            "translator response conversion failed".into()
                                        });
                                        Err((message, None))
                                    }
                                    Ok(raw) => {
                                        match Python::attach(|py| -> PyResult<_> {
                                            value
                                                .bind(py)
                                                .call_method0("strip")?
                                                .extract::<String>()
                                                .map_err(Into::into)
                                        }) {
                                            Ok(value) => Ok((value, Some(raw))),
                                            Err(error) => {
                                                let message = Python::attach(|py| {
                                                    error.value(py).str().map(|message| {
                                                        message.to_string_lossy().into_owned()
                                                    })
                                                })
                                                .unwrap_or_else(|_| {
                                                    "translator response strip failed".into()
                                                });
                                                Err((message, Some(raw)))
                                            }
                                        }
                                    }
                                }
                            }
                            Ok(None) => return Ok((id, prompt, inputs, None)),
                            Err(crate::callbacks::CallbackError::Python(error)) => {
                                let message = Python::attach(|py| {
                                    error
                                        .value(py)
                                        .str()
                                        .map(|message| message.to_string_lossy().into_owned())
                                })
                                .unwrap_or_else(|_| "translator request failed".into());
                                return Ok((id, prompt, inputs, Some(Err((message, None)))));
                            }
                            Err(crate::callbacks::CallbackError::Bridge(error)) => {
                                return Err(py_error(error));
                            }
                        };
                        Ok((id, prompt, inputs, Some(value)))
                    });
                    by_batch.push(work);
                }
                while let Some(joined) = a_tasks.join_next().await {
                    let (batch_index, _prompt, inputs, response) =
                        joined.map_err(py_error)??;
                    let work = &by_batch[batch_index];
                    let min_length = stage::shortest_text(work.batch.kind_of_text, min_length);
                    if !work.admitted.load(Ordering::Acquire) {
                        continue;
                    }
                    let (response, tracker_output, request_error) = match response {
                        Some(Ok((value, tracker_output))) => (value, tracker_output, None),
                        Some(Err((error, tracker_output))) => {
                            (String::new(), tracker_output, Some(error))
                        }
                        None => (String::new(), None, None),
                    };
                    let parsed = stage::interpret_response(
                        &response,
                        &inputs,
                        work.batch.kind_of_text,
                    );
                    let outer_error = request_error.is_some() || parsed.error.is_some();
                    counters_out.0.fetch_add(parsed.ok_count, Ordering::Relaxed);
                    counters_out.1.fetch_add(
                        parsed.fallback_count + if outer_error { inputs.len() } else { 0 },
                        Ordering::Relaxed,
                    );
                    counters_out.2.fetch_add(
                        parsed.processed + if outer_error { inputs.len() } else { 0 },
                        Ordering::Relaxed,
                    );
                    let group_index = work.tracker_group;
                    let mut item_outputs = Vec::new();
                    for item in parsed.items {
                        item_outputs.push((item.id, item.output));
                    }
                    if work.batch.kind_of_text == stage::TextKind::Continued {
                        item_outputs.sort_by_key(|(id, _): &(usize, String)| *id);
                        for cut in 1..item_outputs.len() {
                            let (before, after) = item_outputs.split_at_mut(cut);
                            if let (Some(b), Some(n)) =
                                (inputs.get(before[cut - 1].0), inputs.get(after[0].0))
                            {
                                split_paragraphs::drop_cut_word(b, n, &mut after[0].1);
                            }
                            split_paragraphs::tidy_cut(&mut before[cut - 1].1, &mut after[0].1);
                        }
                    }
                    // The same words in a table get the same translation.
                    if work.batch.kind_of_text == stage::TextKind::Table {
                        let mut known = HashMap::<&str, String>::new();
                        for (id, output) in &mut item_outputs {
                            if let Some(input) = inputs.get(*id) {
                                *output = known.entry(input).or_insert_with(|| output.clone()).clone();
                            }
                        }
                    }
                    let llm_error = request_error.or(parsed.error);
                    let fallback_errors = parsed.fallback_errors;
                    let fallback_indices = if llm_error.is_some() {
                        (0..inputs.len()).collect()
                    } else {
                        parsed.fallback_indices
                    };
                    // When a piece of a cut paragraph is missing, its text may stand in the piece
                    // before, so then all the pieces are translated again on their own.
                    let pieces_too_short = (work.batch.kind_of_text == stage::TextKind::Continued).then(|| {
                        let pieces = work
                            .jobs
                            .iter()
                            .filter_map(|job| job.input.as_ref())
                            .filter(|input| input.text.chars().count() >= min_length)
                            .enumerate()
                            .map(|(position, input)| {
                                let output = item_outputs.iter().find(|(id, _)| *id == position);
                                (input, output.map_or("", |(_, text)| text.as_str()))
                            })
                            .collect::<Vec<_>>();
                        ordinary_stage::are_pieces_too_short(&pieces)
                    });
                    let mut input_position = 0usize;
                    for (tracker_index, id) in work.batch.paragraphs.iter().enumerate() {
                        let Some(job) = work
                            .jobs
                            .iter()
                            .find(|job| job.page == id.page && job.paragraph == id.index)
                            .cloned()
                        else {
                            continue;
                        };
                        if job.missing_font_style.is_some() {
                            break;
                        }
                        let Some(input) = job.input.clone() else {
                            progress.report(1, None).map_err(|e| e.into_python())?;
                            continue;
                        };
                        if input.text.chars().count() < min_length {
                            let slot = match work.batch.kind {
                                stage::GroupKind::Page => {
                                    &mut result_tracking.page[id.page].paragraph[id.index]
                                }
                                stage::GroupKind::CrossPage => {
                                    &mut result_tracking.cross_page[work.tracker_group].paragraph
                                        [tracker_index]
                                }
                                stage::GroupKind::CrossColumn => {
                                    &mut result_tracking.cross_column[work.tracker_group].paragraph
                                        [tracker_index]
                                }
                            };
                            slot.pdf_unicode = Some(job.text.clone());
                            slot.input = Some(input.text.clone());
                            slot.original_placeholders = input.original_tokens.clone();
                            slot.placeholders = ordinary::tracking_placeholders(&input);
                            progress.report(1, None).map_err(|e| e.into_python())?;
                            continue;
                        }
                        let pos = input_position;
                        input_position += 1;
                        let (tracker_kind, tracker_group) =
                            if work.batch.kind == stage::GroupKind::Page {
                                (work.batch.kind, id.page)
                            } else {
                                (work.batch.kind, group_index)
                            };
                        let slot = match tracker_kind {
                            stage::GroupKind::Page => {
                                &mut result_tracking.page[tracker_group].paragraph[id.index]
                            }
                            stage::GroupKind::CrossPage => {
                                &mut result_tracking.cross_page[tracker_group].paragraph
                                    [tracker_index]
                            }
                            stage::GroupKind::CrossColumn => {
                                &mut result_tracking.cross_column[tracker_group].paragraph
                                    [tracker_index]
                            }
                        };
                        if slot.input.is_none() {
                            slot.pdf_unicode = Some(job.text.clone());
                            slot.input = Some(input.text.clone());
                            slot.original_placeholders = input.original_tokens.clone();
                            slot.placeholders = ordinary::tracking_placeholders(&input);
                            slot.multi_paragraph_id = Some(work.batch.id);
                            slot.multi_paragraph_index = Some(pos);
                            let mut llm_tracker = ordinary_stage::LlmTracking {
                                input: if work.prepare_error.is_some() {
                                    String::new()
                                } else {
                                    work.prompt.clone()
                                },
                                output: tracker_output.clone().unwrap_or_default(),
                                ..Default::default()
                            };
                            if let Some(error) = &llm_error {
                                llm_tracker.has_error = true;
                                llm_tracker.error_message =
                                    format!("Error {error} during translation. try fallback");
                                llm_tracker.fallback_to_translate = true;
                            } else if let Some((_, error, full_match)) =
                                fallback_errors.iter().find(|(index, _, _)| *index == pos)
                            {
                                llm_tracker.has_error = true;
                                llm_tracker.error_message = error.clone();
                                llm_tracker.placeholder_full_match = *full_match;
                                llm_tracker.fallback_to_translate = true;
                            } else if fallback_indices.contains(&pos) {
                                llm_tracker.fallback_to_translate = true;
                            }
                            slot.llm_translate_trackers.push(llm_tracker);
                        }
                        let mut matching_outputs = item_outputs
                            .iter()
                            .filter(|(index, _)| *index == pos)
                            .map(|(_, text)| text.clone())
                            .collect::<Vec<_>>();
                        // A paragraph that lost a formula or other text is translated again on its own.
                        let formula_check = matching_outputs
                            .iter()
                            .map(|text| {
                                let mut check = ordinary_stage::check_formulas(&input, text);
                                check.short = pieces_too_short.unwrap_or(check.short);
                                check
                            })
                            .find(|check| !check.is_ok())
                            .filter(|_| {
                                job.fallback_input
                                    .as_ref()
                                    .is_some_and(|i| i.text.chars().count() >= min_length)
                            });
                        let wrong_outputs = if let Some(check) = &formula_check {
                            if let Some(last) = slot.llm_translate_trackers.last_mut() {
                                last.has_error = true;
                                last.error_message = format!(
                                    "Formulas lost: {:?}, repeated: {:?}, too short: {}, fallback.",
                                    check.lost, check.repeated, check.short
                                );
                                last.fallback_to_translate = true;
                            }
                            std::mem::take(&mut matching_outputs).len()
                        } else {
                            0
                        };
                        for text in matching_outputs {
                            outputs.push(Output {
                                job: job.clone(),
                                input: input.clone(),
                                text,
                                fallback: false,
                kept_original: false,
                                fallback_prompt: None,
                                tracker_kind,
                                tracker_group,
                                tracker_index,
                            });
                            progress.report(1, None).map_err(|e| e.into_python())?;
                        }
                        let fallback_times = fallback_indices
                            .iter()
                            .filter(|index| **index == pos)
                            .count()
                            + wrong_outputs;
                        if fallback_times > 0 {
                            slot.pdf_unicode = Some(job.tracker_unicode.clone());
                            if let Some(fallback_input) = &job.fallback_input {
                                slot.input = Some(fallback_input.text.clone());
                                slot.original_placeholders = fallback_input.original_tokens.clone();
                                slot.placeholders =
                                    ordinary::tracking_placeholders(fallback_input);
                            }
                        }
                        for _ in 0..fallback_times {
                            let Some(request) =
                                fallback_request(&job, formula_hints, llm_error.is_some())
                            else {
                                progress.report(1, None).map_err(|e| e.into_python())?;
                                continue;
                            };
                            let text = request.text.clone();
                            if text.chars().count() < min_length {
                                progress.report(1, None).map_err(|e| e.into_python())?;
                                continue;
                            }
                            let (fallback_title, fallback_local) = (
                                work.title_context.as_ref(),
                                work.local_title_context.as_ref(),
                            );
                            let neighbor = |position: Option<usize>| {
                                position
                                    .filter(|_| work.batch.kind_of_text == stage::TextKind::Continued)
                                    .and_then(|position| inputs.get(position))
                                    .map(String::as_str)
                            };
                            let neighbors = split_paragraphs::neighbors_hint(
                                neighbor(pos.checked_sub(1)),
                                neighbor(Some(pos + 1)),
                            );
                            let context = ordinary_stage::context_block(
                                fallback_title.map(|(id, t)| (id.as_str(), t.as_str())),
                                fallback_local.map(|(id, t)| (id.as_str(), t.as_str())),
                                request.formula_hint.as_deref(),
                            );
                            let glossary = ordinary_stage::glossary_block(&text, &glossaries);
                            let render = {
                                let (roles, lang) = (roles.clone(), lang.clone());
                                move |reminder: &str| {
                                    ordinary_stage::render_prompt(
                                        &roles,
                                        &lang,
                                        &glossary,
                                        &format!("{context}{neighbors}{reminder}"),
                                        &text,
                                    )
                                }
                            };
                            let prompt = render(&formula_check.as_ref().map_or_else(
                                String::new,
                                |check| ordinary_stage::formula_reminder(&request.input, check, 1),
                            ));
                            let fallback_token_count = request.paragraph_token_count;
                            let pool = Arc::clone(&pool_b);
                            let flag = flag.clone();
                            let p = progress.clone();
                            let job_id = format!("fallback:{}:{}", job.page, job.paragraph);
                            let job_for_task = job.clone();
                            let input_for_task = request.input;
                            let indices = (tracker_kind, tracker_group, tracker_index);
                            b_tasks.spawn(async move {
                                let mut prompt = prompt;
                                let mut attempt = 1;
                                loop {
                                    let (args, kwargs) = Python::attach(|py| {
                                        request_args(py, &prompt, fallback_token_count, false)
                                    })?;
                                    let flag = flag.clone();
                                    let response = pool
                                        .request(
                                            "llm_translate",
                                            if attempt == 1 {
                                                job_id.clone()
                                            } else {
                                                format!("{job_id}:{attempt}")
                                            },
                                            args,
                                            Some(kwargs),
                                            1_048_576 - fallback_token_count as i64,
                                            move || !flag.is_cancelled(),
                                        )
                                        .await;
                                    break match response {
                                        Ok(Some(value)) => {
                                            let text = Python::attach(|py| {
                                                value.bind(py).extract::<String>().map_err(|_| {
                                                    PyTypeError::new_err(
                                                        "fallback llm_translate response must be a string",
                                                    )
                                                })
                                            })?;
                                            let check =
                                                ordinary_stage::check_formulas(&input_for_task, &text);
                                            let text = if check.is_complete() {
                                                text
                                            } else if attempt < FORMULA_ATTEMPTS {
                                                attempt += 1;
                                                prompt = render(&ordinary_stage::formula_reminder(
                                                    &input_for_task,
                                                    &check,
                                                    attempt,
                                                ));
                                                continue;
                                            } else {
                                                log::warn!(
                                                    target: LOG_TARGET,
                                                    "Kept the original of paragraph {}:{}, because its translation lost {:?} or other text",
                                                    job_for_task.page,
                                                    job_for_task.paragraph,
                                                    check.lost
                                                );
                                                input_for_task.text.clone()
                                            };
                                            p.report(1, None).map_err(|e| e.into_python())?;
                                            Ok(PoolBOutcome::Done(Some(Output {
                                                job: job_for_task,
                                                input: input_for_task,
                                                text,
                                                fallback: true,
                                                kept_original: !check.is_complete(),
                                                fallback_prompt: Some(prompt),
                                                tracker_kind: indices.0,
                                                tracker_group: indices.1,
                                                tracker_index: indices.2,
                                            })))
                                        }
                                        Ok(None) => Ok(PoolBOutcome::Done(None)),
                                        Err(crate::callbacks::CallbackError::Python(err)) => {
                                            Ok(PoolBOutcome::PythonError {
                                                page: job_for_task.page,
                                                paragraph: job_for_task.paragraph,
                                                message: err.to_string(),
                                            })
                                        }
                                        Err(crate::callbacks::CallbackError::Bridge(error)) => {
                                            Err(py_error(error))
                                        }
                                    };
                                }
                            });
                        }
                    }
                }
                while let Some(joined) = b_tasks.join_next().await {
                    match joined.map_err(py_error)?? {
                        PoolBOutcome::Done(Some(output)) => outputs.push(output),
                        PoolBOutcome::Done(None) => {}
                        PoolBOutcome::PythonError {
                            page,
                            paragraph,
                            message,
                        } => {
                            pool_b_errors.insert((page, paragraph), message);
                        }
                    }
                }
                Ok::<_, PyErr>((outputs, pool_b_errors))
            });
            match run {
                Ok((outputs, pool_b_errors)) => {
                    progress.end(None).map_err(ProgressError::into_python)?;
                    Ok((outputs, pool_b_errors, result_tracking))
                }
                Err(error) => {
                    let _ = progress.end(None);
                    Err(error)
                }
            }
        })?;

    let hallucination_ids = Python::attach(|py| -> PyResult<Vec<u64>> {
        let mut regex = RegexService {
            service: translator_for_regex.bind(py).clone(),
        };
        [
            patterns.formula.as_str(),
            patterns.rich_left.as_str(),
            patterns.rich_right.as_str(),
        ]
        .into_iter()
        .map(|pattern| regex.compile(pattern, true))
        .collect()
    })?;

    report_untranslated(py, config, &document, &outputs, &pool_b_errors, &by_id)?;

    let mut applied_by_id: HashMap<(usize, usize), AppliedLlmParagraph> = HashMap::new();
    for output in outputs {
        let src_para = &document.pages()[output.job.page].paragraphs()[output.job.paragraph];
        let slot = match output.tracker_kind {
            stage::GroupKind::Page => {
                &mut result_tracking.page[output.tracker_group].paragraph[output.job.paragraph]
            }
            stage::GroupKind::CrossPage => {
                &mut result_tracking.cross_page[output.tracker_group].paragraph
                    [output.tracker_index]
            }
            stage::GroupKind::CrossColumn => {
                &mut result_tracking.cross_column[output.tracker_group].paragraph
                    [output.tracker_index]
            }
        };
        let applied = Python::attach(|py| {
            apply_llm_output(
                src_para,
                &output.input,
                &output.text,
                output.fallback,
                output.fallback_prompt,
                translator_for_regex.bind(py),
                &hallucination_ids,
                slot,
            )
        })?;
        applied_by_id.insert((output.job.page, output.job.paragraph), applied);
    }

    let sf_pages = std::mem::take(document.pages_mut());
    let mut tr_pages = Vec::with_capacity(sf_pages.len());
    for (page_idx, mut sf_page) in sf_pages.into_iter().enumerate() {
        let src_paragraphs = std::mem::take(sf_page.paragraphs_mut());
        let mut out_paragraphs: Vec<TranslationParagraph> =
            Vec::with_capacity(src_paragraphs.len());
        for (para_idx, mut src_para) in src_paragraphs.into_iter().enumerate() {
            let key = (page_idx, para_idx);
            if let Some(applied) = applied_by_id.remove(&key) {
                out_paragraphs.push(materialize_applied_paragraph(src_para, applied));
            } else if let Some(err) = pool_b_errors.get(&key) {
                let outcome = build_passthrough_outcome(
                    src_para.content(),
                    PassthroughReason::Failed {
                        failure: TranslationFailureKind::TranslatorError {
                            path: TranslationPath::LlmOnly,
                            error: err.clone(),
                        },
                    },
                );
                let content =
                    ordinary::sf_content_to_tr_content(std::mem::take(src_para.content_mut()));
                out_paragraphs.push(src_para.into_translation(content, Vec::new(), outcome));
            } else {
                let job = by_id.get(&key);
                if job.is_some_and(|j| j.invisible_metadata) {
                    let outcome = build_passthrough_outcome(
                        src_para.content(),
                        PassthroughReason::InvisibleMetadata,
                    );
                    let content =
                        ordinary::sf_content_to_tr_content(std::mem::take(src_para.content_mut()));
                    out_paragraphs.push(src_para.into_translation(content, Vec::new(), outcome));
                    continue;
                }
                let skip_reason = if let Some(err) = job.and_then(|j| j.missing_font_style.as_ref())
                {
                    SkipTranslationReason::MissingFontStyle {
                        error: err.key_error_message(),
                    }
                } else if let Some(reason) = job.and_then(|j| j.ineligible_reason.clone()) {
                    SkipTranslationReason::NotEligible { reason }
                } else if let Some(j) = job.filter(|j| j.cid) {
                    let _ = j;
                    SkipTranslationReason::NotEligible {
                        reason: IneligibleReason::CidText,
                    }
                } else if let Some(j) = job {
                    SkipTranslationReason::NotEligible {
                        reason: IneligibleReason::BelowMinLength {
                            chars: j.text.chars().count(),
                            min_length,
                        },
                    }
                } else {
                    SkipTranslationReason::NotEligible {
                        reason: IneligibleReason::EmptyComposition,
                    }
                };
                let outcome = build_skipped_translation_outcome(src_para.content(), skip_reason);
                let content =
                    ordinary::sf_content_to_tr_content(std::mem::take(src_para.content_mut()));
                out_paragraphs.push(src_para.into_translation(content, Vec::new(), outcome));
            }
        }
        let xobjects = sf_page
            .xobjects()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasFormXobject::into_translation)
            .collect();
        let layouts = sf_page
            .layouts()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasLayoutRegion::into_translation)
            .collect();
        let debug_rectangles = sf_page
            .debug_rectangles()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasDebugRectangle::into_translation)
            .collect();
        let debug_labels = sf_page
            .debug_labels()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasDebugLabel::into_translation)
            .collect();
        let ungrouped_characters = sf_page
            .ungrouped_characters()
            .iter()
            .cloned()
            .map(ordinary::sf_char_to_tr_char)
            .collect();
        let curves = sf_page
            .curves()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasCurve::into_translation)
            .collect();
        let forms = sf_page
            .forms()
            .iter()
            .cloned()
            .map(babeldoc_ir::StylesAndFormulasFormInstance::into_translation)
            .collect();
        tr_pages.push(sf_page.into_translation(
            xobjects,
            layouts,
            debug_rectangles,
            debug_labels,
            out_paragraphs,
            ungrouped_characters,
            curves,
            forms,
        ));
    }

    if write_tracking {
        if let Some(parent) = std::path::Path::new(&tracking_path).parent() {
            std::fs::create_dir_all(parent).map_err(py_error)?;
        }
        std::fs::write(&tracking_path, result_tracking.to_json()).map_err(py_error)?;
    }
    let tr_doc = document.into_translation(tr_pages);
    Ok((
        tr_doc,
        (
            counters.0.load(Ordering::Relaxed),
            counters.1.load(Ordering::Relaxed),
            counters.2.load(Ordering::Relaxed),
        ),
    ))
}


use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use shear_domain::{
    CompatibilityFix, ContainerFormat, CropRect, CutMode, CutWarning, DEFAULT_WAVEFORM_CAP_BYTES,
    ExportSpeed, FrameIndex, FrameRateCap, GopKind, IssueSeverity, JobGen, MergeClipEntry,
    OutputPolicy, QualityLevel, RequestedRange, ResolutionCap, ResolvedAudioPlan,
    ResolvedRateControl, SpeedAudioPolicy, StreamIndex, StreamKind, ThumbKey, TranscodeAudioMode,
    TranscodeConfig, VideoCodecChoice, build_export_plan, chapters_to_frame_ranges,
    check_export_compatibility, check_merge_compatibility, plan_transcode,
};
use shear_media::indexer::{
    CoverArtFormat, IndexEvent, IndexerActor, index_media_fast, index_media_full,
};
use shear_media::remuxer::{
    ConcatOptions, HiddenFrames, RemuxOptions, SpeedRemuxOptions, TranscodeExportOptions,
    concat_files_to_path, export_transcode_to_path, export_transcode_to_path_with_report,
    hidden_frames, probe_available_encoders, remux_plan_to_path, remux_segments_to_path,
    remux_segments_with_speed,
};
use shear_media::thumb_worker::{ThumbWorker, decode_single_thumbnail};
use shear_media::verify::verify_staged_file;
use shear_media::waveform_worker::{WaveformWorker, extract_waveform_pyramid};
use shear_media::{MediaError, init_media_runtime};
use shear_win_platform::commit::{
    StageHandle, preflight_disk_space, read_file_modified_time, read_journal,
    reconcile_orphaned_parts,
};

static INIT_DLLS: Once = Once::new();
static SYNTH_VFR_H264: OnceLock<Option<PathBuf>> = OnceLock::new();
static SYNTH_HDR10_HEVC: OnceLock<Option<PathBuf>> = OnceLock::new();

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn require_golden_fixtures() -> bool {
    std::env::var("SHEAR_REQUIRE_GOLDEN_FIXTURES").as_deref() == Ok("1")
}

fn ensure_media_runtime() -> bool {
    if !shear_media_sys::has_ffmpeg_sdk() {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 but shear-media-sys was built without FFmpeg SDK"
        );
        return false;
    }
    let bin = repo_root().join(".local-media").join("bin");
    if !bin.is_dir() {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 but media runtime bin dir is missing: {}",
            bin.display()
        );
        return false;
    }
    INIT_DLLS.call_once(|| {
        init_media_runtime(&bin).expect("init_media_runtime(.local-media/bin)");
    });
    true
}

fn ensure_vfr_h264_fixture() -> Option<PathBuf> {
    let local = repo_root()
        .join(".local-media")
        .join("fixtures")
        .join("test_vfr_h264.mp4");
    if local.exists() {
        return Some(local);
    }
    let synthesized = SYNTH_VFR_H264.get_or_init(|| {
        let ffmpeg = ffmpeg_cli()?;
        let dir = std::env::temp_dir().join(format!("shear_synth_fixtures_{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let out = dir.join("test_vfr_h264.mp4");
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30:duration=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=12",
                "-ac",
                "2",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-bf",
                "2",
                "-crf",
                "18",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
            ])
            .arg(&out)
            .status()
            .ok()?;
        if status.success() && out.exists() {
            Some(out)
        } else {
            None
        }
    });
    if synthesized.is_none() && require_golden_fixtures() {
        panic!(
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 but test_vfr_h264.mp4 was missing and could not be synthesized"
        );
    }
    synthesized.clone()
}

fn ensure_hdr10_hevc_fixture() -> Option<PathBuf> {
    let local = repo_root()
        .join(".local-media")
        .join("fixtures")
        .join("test_hdr10_hevc.mkv");
    if local.exists() {
        return Some(local);
    }
    let synthesized = SYNTH_HDR10_HEVC.get_or_init(|| {
        let ffmpeg = ffmpeg_cli()?;
        let dir = std::env::temp_dir().join(format!("shear_synth_fixtures_{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let out = dir.join("test_hdr10_hevc.mkv");
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
                "-ac",
                "2",
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p10le",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-colorspace",
                "bt2020nc",
                "-x265-params",
                "open-gop=1:keyint=60:min-keyint=60:scenecut=0:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:log-level=error",
                "-c:a",
                "libopus",
                "-b:a",
                "128k",
            ])
            .arg(&out)
            .status()
            .ok()?;
        if status.success() && out.exists() {
            Some(out)
        } else {
            None
        }
    });
    if synthesized.is_none() && require_golden_fixtures() {
        panic!(
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 but test_hdr10_hevc.mkv was missing and could not be synthesized"
        );
    }
    synthesized.clone()
}

fn ffmpeg_cli() -> Option<PathBuf> {
    if Command::new("ffmpeg").arg("-version").output().is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

fn temp_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("shear_golden_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_transactional_cut(
    src: &Path,
    dest: &Path,
    journal: &Path,
    segments: &[RequestedRange],
    merge: bool,
    replace: bool,
) -> (
    shear_media::indexer::IndexedMedia,
    shear_media::verify::ColdSeekReport,
    Vec<CutWarning>,
) {
    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(src, &cancel).expect("index_media_full");
    let enabled: Vec<_> = indexed
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();

    let policy = if replace {
        OutputPolicy::ReplaceExisting(dest.to_path_buf())
    } else {
        OutputPolicy::NewFile(dest.to_path_buf())
    };
    let plan = build_export_plan(
        &indexed.index,
        src.to_path_buf(),
        CutMode::KeyframeAligned,
        segments,
        merge,
        enabled,
        policy.clone(),
    )
    .expect("build_export_plan");

    let warnings: Vec<CutWarning> = plan
        .segments
        .iter()
        .flat_map(|s| s.warnings.clone())
        .collect();

    let dest_dir = dest.parent().unwrap();
    let est_size = std::fs::metadata(src)
        .map(|m| m.len())
        .unwrap_or(1024 * 1024);
    preflight_disk_space(dest_dir, est_size).expect("preflight disk space");

    let stage = StageHandle::prepare(dest, journal.to_path_buf()).expect("StageHandle::prepare");
    let mut last_prog = 0.0;
    let joins = remux_plan_to_path(
        &indexed.index,
        &plan,
        RemuxOptions::default(),
        stage.part_path(),
        &cancel,
        |p| {
            if p > last_prog {
                last_prog = p;
            }
        },
    )
    .expect("remux_plan_to_path");
    assert!(
        last_prog >= 0.99,
        "expected progress to reach completion, got {last_prog}"
    );

    stage.sync_to_disk().expect("sync staged part");
    let report = verify_staged_file(stage.part_path(), &joins).expect("verify_staged_file");
    assert!(report.decoded_probe_frames >= 1);

    let committed = stage.commit(&policy).expect("atomic commit");
    assert_eq!(committed, dest);
    assert!(reconcile_orphaned_parts(journal).is_empty());

    (indexed, report, warnings)
}

#[test]
fn golden_vfr_h264_fast_index_and_multi_segment_merge_cut() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let fast = index_media_fast(&clip, &cancel).expect("fast index VFR MP4");
    let fast_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(fast.index.frame_count() >= 100);
    assert!(fast_ms < 200.0, "fast header index took {fast_ms:.2} ms");

    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    assert!(full.index.keyframe_count() >= 4);
    let kf = full.index.keyframes();
    // Cut two disjoint GOP segments and merge them into a single continuous MP4.
    let seg1 = RequestedRange::new(kf[0], kf[2]).unwrap();
    let seg2 = RequestedRange::new(kf[3], FrameIndex(full.index.frame_count())).unwrap();

    let dir = temp_test_dir("vfr_merge");
    let out = dir.join("vfr-merged.mp4");
    let journal = dir.join("journal.tsv");

    let (_idx, report, _warns) =
        run_transactional_cut(&clip, &out, &journal, &[seg1, seg2], true, false);
    assert!(
        report.decoded_probe_frames >= 2,
        "must decode start and merged join"
    );
    assert!(report.duration_us > 1_000_000);

    // Also verify SDR thumbnail decode succeeds on the VFR clip.
    let bgra = decode_single_thumbnail(&clip, 1.0, 160, 90).expect("SDR thumbnail decode");
    assert_eq!(bgra.len(), 160 * 90 * 4);
    assert!(
        bgra.iter().any(|&b| b > 20),
        "thumbnail should not be all black"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_vfr_h264_multi_segment_split_export() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    assert!(full.index.keyframe_count() >= 4);
    let kf = full.index.keyframes();

    // Two disjoint segments with deliberately different GOP spans so their output durations differ.
    let seg1 = RequestedRange::new(kf[0], kf[1]).unwrap();
    let seg2 = RequestedRange::new(kf[2], FrameIndex(full.index.frame_count())).unwrap();

    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();

    let dir = temp_test_dir("vfr_split");
    let base_out = dir.join("vfr-split.mp4");
    let journal = dir.join("journal.tsv");

    let plan = build_export_plan(
        &full.index,
        clip.clone(),
        CutMode::KeyframeAligned,
        &[seg1, seg2],
        false,
        enabled,
        OutputPolicy::NewFile(base_out.clone()),
    )
    .expect("build split export plan");

    assert!(plan.is_multi_file());
    let jobs = plan.output_jobs();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].output.path(), &dir.join("vfr-split-01.mp4"));
    assert_eq!(jobs[1].output.path(), &dir.join("vfr-split-02.mp4"));

    let est_size = std::fs::metadata(&clip)
        .map(|m| m.len())
        .unwrap_or(1024 * 1024);
    preflight_disk_space(&dir, est_size).expect("preflight disk space");

    let mut committed_paths = Vec::new();
    let mut reports = Vec::new();
    let mut expected_durations_sec = Vec::new();

    for job in &jobs {
        assert_eq!(job.segments.len(), 1);
        let seg = &job.segments[0];
        let expected_sec = (full.index.boundary_pts(seg.effective_end).to_seconds()
            - full.index.boundary_pts(seg.effective_start).to_seconds())
        .max(0.0);
        expected_durations_sec.push(expected_sec);

        let stage =
            StageHandle::prepare(job.output.path(), journal.clone()).expect("StageHandle::prepare");
        let mut last_prog = 0.0;
        let joins = remux_segments_to_path(
            &full.index,
            &plan.source_path,
            &job.segments,
            &plan.enabled_streams,
            RemuxOptions::default(),
            stage.part_path(),
            &cancel,
            |p| {
                if p > last_prog {
                    last_prog = p;
                }
            },
        )
        .expect("remux_segments_to_path");
        assert!(joins.is_empty(), "single-segment split file has no joins");
        assert!(
            last_prog >= 0.99,
            "expected split job progress to reach completion, got {last_prog}"
        );

        stage.sync_to_disk().expect("sync split staged part");
        let report = verify_staged_file(stage.part_path(), &joins).expect("verify split part");
        assert!(
            report.decoded_probe_frames >= 2,
            "each split output must decode cleanly at start and end"
        );
        assert!(report.duration_us > 0);

        let committed = stage.commit(&job.output).expect("atomic commit split job");
        assert_eq!(&committed, job.output.path());
        committed_paths.push(committed);
        reports.push(report);
    }

    assert!(
        !base_out.exists(),
        "unnumbered base output path must not be created in split mode"
    );
    for (i, path) in committed_paths.iter().enumerate() {
        assert!(path.exists(), "split output {} missing on disk", i + 1);
        let actual_sec = reports[i].duration_us as f64 / 1_000_000.0;
        let expected_sec = expected_durations_sec[i];
        assert!(
            (actual_sec - expected_sec).abs() < 0.35,
            "split output {} duration {actual_sec:.3}s drifted from expected {expected_sec:.3}s",
            i + 1
        );
        let reindexed = index_media_fast(path, &cancel).expect("reindex committed split output");
        assert!(reindexed.index.frame_count() > 0);
    }
    assert_ne!(
        reports[0].duration_us, reports[1].duration_us,
        "split outputs must reflect their distinct segment spans"
    );
    assert!(read_journal(&journal).is_empty());
    assert!(reconcile_orphaned_parts(&journal).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_hdr10_hevc_mkv_cues_cut_and_zscale_tonemap_thumbnail() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_hdr10_hevc_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let fast = index_media_fast(&clip, &cancel).expect("fast MKV Cues index");
    let fast_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(fast.is_hdr, "expected HDR10 detection on BT.2020 PQ clip");
    assert!(fast.index.keyframe_count() >= 2);
    assert!(fast_ms < 200.0, "MKV Cues fast index took {fast_ms:.2} ms");

    let full = index_media_full(&clip, &cancel).expect("full MKV index");
    let kf = full.index.keyframes();
    let seg = RequestedRange::new(kf[1], FrameIndex(full.index.frame_count())).unwrap();

    let dir = temp_test_dir("hdr10_mkv");
    let out = dir.join("hdr10-cut.mkv");
    let journal = dir.join("journal.tsv");

    let (_idx, report, _warns) = run_transactional_cut(&clip, &out, &journal, &[seg], false, false);
    assert!(report.decoded_probe_frames >= 2);

    // Verify HDR metadata survived the lossless remux.
    let reindexed = index_media_fast(&out, &cancel).expect("reindex cut HDR10 MKV");
    assert!(reindexed.is_hdr, "cut HDR10 MKV lost HDR color signaling");

    // Verify zscale + tonemap HDR->SDR thumbnail decode produces valid bright BGRA image.
    let bgra = decode_single_thumbnail(&clip, 2.0, 160, 90).expect("HDR->SDR zscale thumbnail");
    assert_eq!(bgra.len(), 160 * 90 * 4);
    assert!(
        bgra.iter().any(|&b| b > 30),
        "HDR->SDR thumbnail should contain visible pixels"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_rotated_mp4_preserves_displaymatrix_and_multitrack_audio_waveforms() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };

    let dir = temp_test_dir("rotated_multitrack");
    let src = dir.join("rotated_multitrack.mp4");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-noautorotate",
            "-display_rotation",
            "-90",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000:duration=4",
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map",
            "2:a:0",
            "-c:v",
            "libx264",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:a:1",
            "language=jpn",
        ])
        .arg(&src)
        .status()
        .expect("run ffmpeg to synthesize rotated multi-track MP4");
    assert!(
        status.success(),
        "ffmpeg rotated multi-track synthesis failed"
    );

    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(&src, &cancel).expect("index rotated multi-track MP4");
    assert_eq!(
        indexed.rotation_deg, 90,
        "expected 90-degree displaymatrix on source"
    );
    let audio_streams: Vec<_> = indexed
        .index
        .streams
        .iter()
        .filter(|s| s.kind == StreamKind::Audio)
        .collect();
    assert_eq!(audio_streams.len(), 2, "expected 2 audio tracks");
    assert_eq!(
        indexed.index.first_audio_stream(),
        Some(audio_streams[0].index)
    );
    assert_eq!(
        indexed.index.audio_track_ordinal(audio_streams[0].index),
        Some(1)
    );
    assert_eq!(
        indexed.index.audio_track_ordinal(audio_streams[1].index),
        Some(2)
    );
    for st in &audio_streams {
        assert_eq!(st.sample_rate, Some(48_000));
        assert_eq!(st.channels, Some(1));
    }

    // Extract waveforms on BOTH audio tracks via AVDISCARD_ALL fast path.
    for st in &audio_streams {
        let pyr = extract_waveform_pyramid(
            &src,
            Some(st.index),
            256,
            DEFAULT_WAVEFORM_CAP_BYTES,
            &cancel,
        )
        .expect("extract_waveform_pyramid");
        assert!(
            pyr.base_len() > 200,
            "expected waveform bins for 4s 48kHz audio"
        );
        let summary = pyr.query_range(0, pyr.base_len(), 32);
        assert!(
            summary.iter().any(|p| p.max > 2500 && p.min < -2500),
            "sine wave audio track {} must produce strong min/max peaks",
            st.index.0
        );
        assert!(
            summary
                .iter()
                .any(|p| p.rms > 1500 && i32::from(p.rms) < i32::from(p.max)),
            "sine wave audio track {} must extract true RMS strictly below peak",
            st.index.0
        );
    }

    // Cut middle 2 seconds and verify both rotation matrix and both audio tracks survive.
    let kf = indexed.index.keyframes();
    let seg = RequestedRange::new(kf[1], kf[3]).unwrap();
    let out = dir.join("rotated-cut.mp4");
    let journal = dir.join("journal.tsv");

    let (_idx, report, _warns) = run_transactional_cut(&src, &out, &journal, &[seg], false, false);
    assert_eq!(
        report.rotation_deg, 90,
        "lossless cut must preserve 90-degree rotation displaymatrix"
    );
    assert_eq!(
        report.stream_count, 3,
        "video + 2 audio streams must all be preserved"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_open_gop_hevc_detects_cra_and_snaps_to_closed_idr() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };

    let dir = temp_test_dir("open_gop_hevc");
    let src = dir.join("open_gop_hevc.mp4");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=4",
            "-c:v",
            "libx265",
            "-x265-params",
            "open-gop=1:keyint=24:min-keyint=24:scenecut=0:log-level=error",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&src)
        .status()
        .expect("run ffmpeg to synthesize Open-GOP HEVC clip");
    assert!(status.success(), "ffmpeg Open-GOP HEVC synthesis failed");

    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(&src, &cancel).expect("index Open-GOP HEVC");

    // Frame 0 is Closed IDR; subsequent keyframes under open-gop=1 are CRA_NUT (NAL type 21).
    let open_kfs: Vec<FrameIndex> = indexed
        .index
        .keyframes()
        .iter()
        .copied()
        .filter(|&fi| {
            indexed.index.frame(fi).unwrap().gop_kind == GopKind::OpenGopWithLeadingFrames
        })
        .collect();
    assert!(
        !open_kfs.is_empty(),
        "expected Open-GOP HEVC CRA keyframes to be detected from NAL unit types"
    );

    let first_cra = open_kfs[0];
    let req = RequestedRange::new(first_cra, FrameIndex(indexed.index.frame_count())).unwrap();
    let out = dir.join("open-gop-safe-cut.mp4");
    let journal = dir.join("journal.tsv");

    let (_idx, report, warnings) =
        run_transactional_cut(&src, &out, &journal, &[req], false, false);
    assert!(
        warnings
            .iter()
            .any(|w| matches!(w, CutWarning::StartSnappedPastOpenGop { .. })),
        "cutting at a CRA keyframe must emit StartSnappedPastOpenGop warning, got: {warnings:?}"
    );
    assert!(report.decoded_probe_frames >= 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_exact_zoomed_thumbnails_produce_distinct_mid_gop_frames() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let (worker, rx) = shear_media::thumb_worker::ThumbWorker::spawn();
    let job_gen = shear_domain::JobGen(1);
    let tiles = vec![
        (
            shear_domain::ThumbKey {
                lod: 3,
                tile_idx: 10,
            },
            2.15,
        ),
        (
            shear_domain::ThumbKey {
                lod: 3,
                tile_idx: 11,
            },
            2.55,
        ),
        (
            shear_domain::ThumbKey {
                lod: 3,
                tile_idx: 12,
            },
            2.95,
        ),
        (
            shear_domain::ThumbKey {
                lod: 3,
                tile_idx: 13,
            },
            3.35,
        ),
    ];
    worker.request_tiles(job_gen, clip, 160, 90, true, tiles);

    let mut received = Vec::new();
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while received.len() < 4 && Instant::now() < deadline {
        if let Ok(frame) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
            received.push(frame);
        }
    }
    assert_eq!(received.len(), 4, "expected 4 exact mid-GOP thumbnails");
    // All 4 timestamps sit inside one 2s GOP; exact decoding must produce 4 distinct frames.
    for pair in received.windows(2) {
        assert_ne!(
            pair[0].bgra, pair[1].bgra,
            "adjacent zoomed tiles at {:.2}s and {:.2}s returned identical frames",
            pair[0].time_sec, pair[1].time_sec
        );
    }
}

#[test]
fn golden_mp4_chapters_import_and_reordered_merge_export() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };

    let dir = temp_test_dir("mp4_chapters");
    let meta_path = dir.join("chapters.txt");
    std::fs::write(
        &meta_path,
        concat!(
            ";FFMETADATA1\n",
            "[CHAPTER]\n",
            "TIMEBASE=1/1000\n",
            "START=0\n",
            "END=3000\n",
            "title=Intro\n",
            "\n",
            "[CHAPTER]\n",
            "TIMEBASE=1/1000\n",
            "START=3000\n",
            "END=6000\n",
            "title=Middle\n",
            "\n",
            "[CHAPTER]\n",
            "TIMEBASE=1/1000\n",
            "START=6000\n",
            "END=9000\n",
            "title=Outro\n",
        ),
    )
    .expect("write FFMETADATA1 chapters file");

    let src = dir.join("chapters_src.mp4");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=9",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=9",
            "-f",
            "ffmetadata",
            "-i",
        ])
        .arg(&meta_path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map_metadata",
            "2",
            "-map_chapters",
            "2",
            "-c:v",
            "libx264",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&src)
        .status()
        .expect("run ffmpeg to synthesize chaptered MP4");
    assert!(status.success(), "ffmpeg chaptered MP4 synthesis failed");

    let cancel = AtomicBool::new(false);
    let fast = index_media_fast(&src, &cancel).expect("fast index chaptered MP4");
    let fast_titles: Vec<&str> = fast
        .index
        .chapters
        .iter()
        .filter_map(|c| c.title.as_deref())
        .collect();
    assert_eq!(fast.index.chapters.len(), 3);
    assert_eq!(fast_titles, vec!["Intro", "Middle", "Outro"]);

    let full = index_media_full(&src, &cancel).expect("full index chaptered MP4");
    let full_titles: Vec<&str> = full
        .index
        .chapters
        .iter()
        .filter_map(|c| c.title.as_deref())
        .collect();
    assert_eq!(full.index.chapters.len(), 3);
    assert_eq!(full_titles, vec!["Intro", "Middle", "Outro"]);

    let ranges = chapters_to_frame_ranges(&full.index);
    assert_eq!(ranges.len(), 3, "expected 3 non-empty chapter frame ranges");
    for (start, end, _) in &ranges {
        assert!(start < end, "chapter range must be non-empty");
    }

    // Reorder segments to [Outro, Intro] and perform a lossless merged export.
    let outro = RequestedRange::new(ranges[2].0, ranges[2].1).unwrap();
    let intro = RequestedRange::new(ranges[0].0, ranges[0].1).unwrap();

    let out = dir.join("reordered-chapters.mp4");
    let journal = dir.join("journal.tsv");
    let (_idx, report, _warns) =
        run_transactional_cut(&src, &out, &journal, &[outro, intro], true, false);
    assert!(
        report.decoded_probe_frames >= 2,
        "reordered merge must decode cleanly across start and join"
    );
    assert!(
        report.duration_us > 4_500_000 && report.duration_us < 7_500_000,
        "expected ~6s reordered merge duration, got {} us",
        report.duration_us
    );

    let reindexed = index_media_fast(&out, &cancel).expect("reindex merged chaptered MP4");
    assert!(reindexed.index.frame_count() > 0);
    let out_titles: Vec<&str> = reindexed
        .index
        .chapters
        .iter()
        .filter_map(|c| c.title.as_deref())
        .collect();
    assert_eq!(out_titles, vec!["Outro", "Intro"]);

    let _ = std::fs::remove_dir_all(&dir);
}

fn ffprobe_cli() -> Option<PathBuf> {
    if Command::new("ffprobe").arg("-version").output().is_ok() {
        return Some(PathBuf::from("ffprobe"));
    }
    None
}

fn run_ffprobe_json(ffprobe: &Path, media: &Path) -> String {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-print_format",
            "json",
        ])
        .arg(media)
        .output()
        .expect("run ffprobe");
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("ffprobe utf8 json")
}

fn assert_bt709_color_tags(ffprobe: &Path, media: &Path) {
    let probe = run_ffprobe_json(ffprobe, media);
    for tag in ["color_primaries", "color_transfer", "color_space"] {
        assert!(
            probe.contains(&format!("\"{tag}\": \"bt709\"")),
            "expected {tag}=bt709 on {}:\n{probe}",
            media.display()
        );
    }
}

/// Checks `media` twice: as muxed, and as the bare video elementary stream, where no container
/// box can answer for a bitstream that carries no colour description of its own.
fn assert_bt709_in_container_and_bitstream(media: &Path) {
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    assert_bt709_color_tags(&ffprobe, media);
    let raw_muxer = match ffprobe_video_codec_name(&ffprobe, media).as_str() {
        "h264" => "h264",
        "hevc" => "hevc",
        "av1" => "obu",
        _ => return,
    };
    let elementary = media.with_extension(raw_muxer);
    let out = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(media)
        .args(["-map", "0:v:0", "-c", "copy", "-f", raw_muxer])
        .arg(&elementary)
        .output()
        .expect("run ffmpeg elementary stream copy");
    assert!(
        out.status.success(),
        "ffmpeg could not copy the video elementary stream of {}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_bt709_color_tags(&ffprobe, &elementary);
}

#[test]
fn golden_lossless_rotation_displaymatrix_mp4_and_mkv() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("lossless_rotation");
    let src = dir.join("top_red_bottom_blue.mp4");
    // 160x80: top half RED (y=0..40), bottom half BLUE (y=40..80)
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=160x40:r=25:d=3,pad=160:80:0:0:blue",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&src)
        .status()
        .expect("synthesize rotation test clip");
    assert!(status.success(), "ffmpeg rotation clip synthesis failed");

    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(&src, &cancel).expect("index rotation source");
    assert_eq!(indexed.rotation_deg, 0);
    let enabled: Vec<_> = indexed
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(indexed.index.frame_count())).unwrap();
    let journal = dir.join("journal.tsv");

    // 1) Rotate +90° CW into BOTH MP4 and MKV and verify ffprobe + pixel orientation.
    for ext in ["mp4", "mkv"] {
        let out = dir.join(format!("rot90.{ext}"));
        let plan = build_export_plan(
            &indexed.index,
            src.clone(),
            CutMode::KeyframeAligned,
            &[req],
            true,
            enabled.clone(),
            OutputPolicy::NewFile(out.clone()),
        )
        .expect("build rotation plan");
        let stage = StageHandle::prepare(&out, journal.clone()).expect("prepare stage");
        let joins = remux_plan_to_path(
            &indexed.index,
            &plan,
            RemuxOptions {
                rotation_cw_deg: 90,
                strip_metadata: false,
            },
            stage.part_path(),
            &cancel,
            |_| {},
        )
        .expect("remux 90 CW");
        stage.sync_to_disk().expect("sync");
        let report = verify_staged_file(stage.part_path(), &joins).expect("verify rotated");
        assert_eq!(
            report.rotation_deg, 90,
            "verify_staged_file must read 90° CW on .{ext}"
        );
        assert!(report.decoded_probe_frames >= 2);
        stage.commit(&plan.output).expect("commit");

        let reindexed = index_media_fast(&out, &cancel).expect("reindex rotated");
        assert_eq!(reindexed.rotation_deg, 90, "index_media_fast .{ext}");

        let probe_json = run_ffprobe_json(&ffprobe, &out);
        assert!(
            probe_json.contains("\"side_data_type\": \"Display Matrix\"")
                && probe_json.contains("\"rotation\": -90"),
            "ffprobe .{ext} missing Display Matrix rotation -90 (90° CW): {probe_json}"
        );

        // Empirically verify autorotated pixels: 160x80 rotated 90° CW -> 80x160 with RED on RIGHT.
        let raw = Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&out)
            .args(["-vframes", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .expect("decode autorotated frame");
        assert!(raw.status.success());
        let (w, h) = (80usize, 160usize);
        assert_eq!(raw.stdout.len(), w * h * 3);
        let left_px = &raw.stdout[(80 * w + 10) * 3..(80 * w + 10) * 3 + 3];
        let right_px = &raw.stdout[(80 * w + 70) * 3..(80 * w + 70) * 3 + 3];
        assert!(
            right_px[0] > 200 && right_px[2] < 50 && left_px[2] > 200 && left_px[0] < 50,
            ".{ext} expected RED on right and BLUE on left for 90° CW, got left={left_px:?} right={right_px:?}"
        );
    }

    // 2) Cumulative rotation on the already-90°-rotated MP4: +90° -> 180°, +270° -> 0° (straightened).
    let rot90_mp4 = dir.join("rot90.mp4");
    let idx90 = index_media_full(&rot90_mp4, &cancel).expect("index rot90.mp4");
    assert_eq!(idx90.rotation_deg, 90);
    let enabled90: Vec<_> = idx90
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req90 = RequestedRange::new(FrameIndex(0), FrameIndex(idx90.index.frame_count())).unwrap();

    for (delta, expected_deg) in [(90, 180), (270, 0)] {
        let out = dir.join(format!("cum_{delta}.mp4"));
        let plan = build_export_plan(
            &idx90.index,
            rot90_mp4.clone(),
            CutMode::KeyframeAligned,
            &[req90],
            true,
            enabled90.clone(),
            OutputPolicy::NewFile(out.clone()),
        )
        .expect("build cumulative plan");
        let stage = StageHandle::prepare(&out, journal.clone()).expect("prepare");
        let joins = remux_plan_to_path(
            &idx90.index,
            &plan,
            RemuxOptions {
                rotation_cw_deg: delta,
                strip_metadata: false,
            },
            stage.part_path(),
            &cancel,
            |_| {},
        )
        .expect("remux cumulative");
        let report = verify_staged_file(stage.part_path(), &joins).expect("verify cumulative");
        assert_eq!(
            report.rotation_deg, expected_deg,
            "90° + {delta}° CW must produce {expected_deg}°"
        );
        stage.commit(&plan.output).expect("commit");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_strip_metadata_removes_container_stream_and_chapter_tags() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("strip_metadata");
    let meta_path = dir.join("meta.txt");
    std::fs::write(
        &meta_path,
        concat!(
            ";FFMETADATA1\n",
            "title=Private Home Video\n",
            "artist=Test User\n",
            "comment=Sensitive Note\n",
            "location=+37.7749-122.4194/\n",
            "creation_time=2026-01-02T03:04:05Z\n",
            "[CHAPTER]\n",
            "TIMEBASE=1/1000\n",
            "START=0\n",
            "END=2000\n",
            "title=Secret Chapter\n",
        ),
    )
    .expect("write metadata");

    let src = dir.join("tagged.mp4");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=25:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-f",
            "ffmetadata",
            "-i",
        ])
        .arg(&meta_path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map_metadata",
            "2",
            "-map_chapters",
            "2",
            "-metadata:s:v:0",
            "title=Private Camera Track",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&src)
        .status()
        .expect("synthesize tagged MP4");
    assert!(status.success());

    let src_probe = run_ffprobe_json(&ffprobe, &src);
    assert!(src_probe.contains("Private Home Video"));
    assert!(src_probe.contains("+37.7749-122.4194/"));
    assert!(src_probe.contains("Secret Chapter"));

    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(&src, &cancel).expect("index tagged");
    let enabled: Vec<_> = indexed
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(indexed.index.frame_count())).unwrap();
    let journal = dir.join("journal.tsv");

    let out = dir.join("stripped.mp4");
    let plan = build_export_plan(
        &indexed.index,
        src.clone(),
        CutMode::KeyframeAligned,
        &[req],
        true,
        enabled,
        OutputPolicy::NewFile(out.clone()),
    )
    .expect("build strip plan");
    let stage = StageHandle::prepare(&out, journal.clone()).expect("stage");
    let joins = remux_plan_to_path(
        &indexed.index,
        &plan,
        RemuxOptions {
            rotation_cw_deg: 0,
            strip_metadata: true,
        },
        stage.part_path(),
        &cancel,
        |_| {},
    )
    .expect("remux stripped");
    stage.sync_to_disk().expect("sync");
    let report = verify_staged_file(stage.part_path(), &joins).expect("verify stripped");
    assert!(report.decoded_probe_frames >= 2);
    stage.commit(&plan.output).expect("commit");

    let out_probe = run_ffprobe_json(&ffprobe, &out);
    for forbidden in [
        "Private Home Video",
        "Test User",
        "Sensitive Note",
        "+37.7749-122.4194/",
        "2026-01-02T03:04:05",
        "Private Camera Track",
        "Secret Chapter",
    ] {
        assert!(
            !out_probe.contains(forbidden),
            "stripped MP4 leaked metadata {forbidden:?}:\n{out_probe}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_audio_only_exports_m4a_flac_opus_mp3_pass_verify_and_ffprobe() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("audio_only");
    let journal = dir.join("journal.tsv");
    let cancel = AtomicBool::new(false);

    // 1) Extract a mid-clip audio-only .m4a from the real VFR H.264/AAC fixture.
    if let Some(vfr_clip) = ensure_vfr_h264_fixture() {
        let full = index_media_full(&vfr_clip, &cancel).expect("index VFR fixture");
        let audio_idx = full
            .index
            .first_audio_stream()
            .expect("VFR fixture has audio");
        let kf = full.index.keyframes();
        let req = RequestedRange::new(kf[1], kf[3]).unwrap();
        let expected_sec = (full.index.boundary_pts(kf[3]).to_seconds()
            - full.index.boundary_pts(kf[1]).to_seconds())
        .max(0.0);

        let out_m4a = dir.join("vfr-audio.m4a");
        let plan = build_export_plan(
            &full.index,
            vfr_clip.clone(),
            CutMode::KeyframeAligned,
            &[req],
            true,
            vec![audio_idx],
            OutputPolicy::NewFile(out_m4a.clone()),
        )
        .expect("build m4a plan");
        let stage = StageHandle::prepare(&out_m4a, journal.clone()).expect("prepare m4a");
        let mut last_prog = 0.0;
        let joins = remux_plan_to_path(
            &full.index,
            &plan,
            RemuxOptions::default(),
            stage.part_path(),
            &cancel,
            |p| {
                if p > last_prog {
                    last_prog = p;
                }
            },
        )
        .expect("remux audio-only m4a");
        assert!(last_prog >= 0.99, "audio-only progress reached {last_prog}");
        stage.sync_to_disk().expect("sync m4a");
        let report = verify_staged_file(stage.part_path(), &joins).expect("verify audio-only m4a");
        assert_eq!(report.video_stream_index, -1);
        assert_eq!(report.stream_count, 1);
        assert!(report.decoded_probe_frames >= 1);
        let actual_sec = report.duration_us as f64 / 1_000_000.0;
        assert!(
            (actual_sec - expected_sec).abs() < 0.35,
            "m4a duration {actual_sec:.3}s drifted from expected {expected_sec:.3}s"
        );
        stage.commit(&plan.output).expect("commit m4a");

        let probe = run_ffprobe_json(&ffprobe, &out_m4a);
        assert!(!probe.contains("\"codec_type\": \"video\""));
        assert!(probe.contains("\"codec_type\": \"audio\""));
        assert!(probe.contains("\"codec_name\": \"aac\""));
    }

    // 2) Verify lossless audio-only extraction for FLAC, Opus, and MP3 muxers.
    for (src_ext, enc, codec_name, out_ext) in [
        ("mkv", "flac", "flac", "flac"),
        ("mkv", "libopus", "opus", "opus"),
        ("mkv", "libmp3lame", "mp3", "mp3"),
    ] {
        let src = dir.join(format!("src_{out_ext}.{src_ext}"));
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=25:duration=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=4",
                "-c:v",
                "libx264",
                "-g",
                "25",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                enc,
            ])
            .arg(&src)
            .status()
            .expect("synthesize audio codec fixture");
        assert!(status.success(), "ffmpeg failed for {enc}");

        let full = index_media_full(&src, &cancel).expect("index audio fixture");
        let audio_idx = full.index.first_audio_stream().expect("has audio");
        let kf = full.index.keyframes();
        let req = RequestedRange::new(kf[1], kf[3]).unwrap();

        let out = dir.join(format!("only.{out_ext}"));
        let plan = build_export_plan(
            &full.index,
            src.clone(),
            CutMode::KeyframeAligned,
            &[req],
            true,
            vec![audio_idx],
            OutputPolicy::NewFile(out.clone()),
        )
        .expect("build audio plan");
        let stage = StageHandle::prepare(&out, journal.clone()).expect("prepare");
        let joins = remux_plan_to_path(
            &full.index,
            &plan,
            RemuxOptions::default(),
            stage.part_path(),
            &cancel,
            |_| {},
        )
        .expect("remux audio-only");
        stage.sync_to_disk().expect("sync");
        let report = verify_staged_file(stage.part_path(), &joins).expect("verify audio-only");
        assert_eq!(report.video_stream_index, -1, ".{out_ext} video idx");
        assert_eq!(report.stream_count, 1, ".{out_ext} stream count");
        assert!(
            report.decoded_probe_frames >= 1,
            ".{out_ext} decoded probes"
        );
        stage.commit(&plan.output).expect("commit");

        let probe = run_ffprobe_json(&ffprobe, &out);
        assert!(
            !probe.contains("\"codec_type\": \"video\""),
            ".{out_ext} should have 0 video streams"
        );
        assert!(
            probe.contains(&format!("\"codec_name\": \"{codec_name}\"")),
            ".{out_ext} expected codec {codec_name}:\n{probe}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn ffprobe_format_key_f64(ffprobe: &Path, media: &Path, entry: &str) -> f64 {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            &format!("format={entry}"),
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(media)
        .output()
        .expect("run ffprobe entry");
    assert!(
        out.status.success(),
        "ffprobe {entry} failed on {}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf8");
    text.trim().parse::<f64>().unwrap_or_else(|e| {
        panic!(
            "failed parsing {entry}={text:?} on {}: {e}",
            media.display()
        )
    })
}

fn assert_ffmpeg_clean_decode(ffmpeg: &Path, media: &Path) {
    let out = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(media)
        .args(["-f", "null", "-"])
        .output()
        .expect("run ffmpeg null decode");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stderr.trim().is_empty(),
        "ffmpeg clean decode failed on {}: status={} stderr={stderr:?}",
        media.display(),
        out.status
    );
}

#[test]
fn golden_audio_only_native_open_index_trim_export_all_five_formats_and_cover_art() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("audio_only_native_all5");
    let journal = dir.join("journal.tsv");
    let cancel = AtomicBool::new(false);

    let formats: [(&str, &[&str], &str, ContainerFormat); 5] = [
        (
            "src.mp3",
            &["-c:a", "libmp3lame", "-b:a", "192k"],
            "mp3",
            ContainerFormat::Mp3,
        ),
        ("src.flac", &["-c:a", "flac"], "flac", ContainerFormat::Flac),
        (
            "src.wav",
            &["-c:a", "pcm_s16le"],
            "pcm_s16le",
            ContainerFormat::Wav,
        ),
        (
            "src.m4a",
            &["-c:a", "aac", "-b:a", "192k"],
            "aac",
            ContainerFormat::M4a,
        ),
        (
            "src.opus",
            &["-c:a", "libopus", "-b:a", "128k"],
            "opus",
            ContainerFormat::Opus,
        ),
    ];

    let mut cases: Vec<(PathBuf, &str, ContainerFormat, &str)> = Vec::new();
    for (filename, enc_args, expected_codec, expected_container) in formats {
        let src = dir.join(filename);
        let mut cmd = Command::new(&ffmpeg);
        cmd.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-ac",
            "2",
        ]);
        cmd.args(enc_args);
        let status = cmd
            .arg(&src)
            .status()
            .expect("synthesize audio-only fixture");
        assert!(status.success(), "ffmpeg failed synthesizing {filename}");
        cases.push((src, expected_codec, expected_container, filename));
    }

    // Also synthesize an .mp3 with embedded 64x64 PNG attached_pic cover art.
    let cover_png = dir.join("cover.png");
    let png_status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64:d=0.1",
            "-frames:v",
            "1",
        ])
        .arg(&cover_png)
        .status()
        .expect("synthesize cover png");
    assert!(png_status.success());

    let mp3_cover = dir.join("src_cover_art.mp3");
    let cover_status = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(dir.join("src.mp3"))
        .arg("-i")
        .arg(&cover_png)
        .args([
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c",
            "copy",
            "-id3v2_version",
            "3",
            "-disposition:v:0",
            "attached_pic",
        ])
        .arg(&mp3_cover)
        .status()
        .expect("synthesize mp3 with attached_pic");
    assert!(cover_status.success());
    cases.push((mp3_cover, "mp3", ContainerFormat::Mp3, "src_cover_art.mp3"));

    for (src, expected_codec, expected_container, label) in cases {
        let fast = index_media_fast(&src, &cancel)
            .unwrap_or_else(|e| panic!("index_media_fast failed on {label}: {e}"));
        assert_eq!(fast.video_width, 0, "{label} fast scan width must be 0");
        assert_eq!(fast.video_height, 0, "{label} fast scan height must be 0");
        assert!(!fast.has_video(), "{label} fast scan must not report video");
        assert!(
            !fast.index.has_primary_video(),
            "{label} fast scan primary stream must be audio"
        );
        assert!(
            fast.index.frame_count() > 10,
            "{label} fast scan mis-indexed packet count={}",
            fast.index.frame_count()
        );

        let full = index_media_full(&src, &cancel)
            .unwrap_or_else(|e| panic!("index_media_full failed on {label}: {e}"));
        assert_eq!(full.video_width, 0, "{label} full scan width must be 0");
        assert_eq!(full.video_height, 0, "{label} full scan height must be 0");
        assert!(!full.has_video(), "{label} full scan must not report video");
        assert!(
            !full.index.has_primary_video(),
            "{label} full scan primary stream must be audio"
        );
        assert!(
            full.index.frame_count() > 10,
            "{label} full scan mis-indexed packet count={}",
            full.index.frame_count()
        );

        let enabled: Vec<_> = full
            .index
            .streams
            .iter()
            .filter(|s| s.default_enabled)
            .map(|s| s.index)
            .collect();
        assert_eq!(
            ContainerFormat::default_for_source(&src, &full.index.streams, &enabled),
            expected_container,
            "{label} default container mismatch"
        );

        // Trim middle 2 seconds (~1.0s .. ~3.0s) and verify clean transactional export.
        let n = full.index.frame_count();
        let req = RequestedRange::new(FrameIndex(n / 4), FrameIndex((n * 3) / 4)).unwrap();
        let out = dir.join(format!("trimmed_{label}"));
        let (_idx, report, _warns) =
            run_transactional_cut(&src, &out, &journal, &[req], true, false);
        assert_eq!(report.video_stream_index, -1, "{label} export has video");
        assert_eq!(report.stream_count, 1, "{label} export stream count");
        assert!(report.decoded_probe_frames >= 1, "{label} verify decode");

        let probe = run_ffprobe_json(&ffprobe, &out);
        assert!(
            !probe.contains("\"codec_type\": \"video\""),
            "{label} exported file unexpectedly contains video:\n{probe}"
        );
        assert!(
            probe.contains(&format!("\"codec_name\": \"{expected_codec}\"")),
            "{label} exported codec mismatch (expected {expected_codec}):\n{probe}"
        );
        let out_dur = ffprobe_format_key_f64(&ffprobe, &out, "duration");
        assert!(
            (out_dur - 2.0).abs() < 0.25,
            "{label} trimmed duration {out_dur:.3}s drifted from expected ~2.0s"
        );
        assert_ffmpeg_clean_decode(&ffmpeg, &out);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_flac_trimmed_and_multi_segment_merged_streaminfo_and_clean_decode() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("flac_streaminfo_merge");
    let journal = dir.join("journal.tsv");
    let cancel = AtomicBool::new(false);

    // 1) 6-second 16-bit stereo 48kHz FLAC source.
    let src16 = dir.join("source6s.flac");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-ac",
            "2",
            "-c:a",
            "flac",
        ])
        .arg(&src16)
        .status()
        .expect("synthesize 6s flac");
    assert!(status.success());

    let full = index_media_full(&src16, &cancel).expect("index 6s flac");
    let frame_at_sec = |sec: f64| -> FrameIndex {
        let ticks = (sec * f64::from(full.index.video_timebase.den())).round() as i64;
        full.index.frame_at_or_before_pts(ticks)
    };

    // Single-segment 2s trim [2.0s, 4.0s) from 6s source.
    let seg_single = RequestedRange::new(frame_at_sec(2.0), frame_at_sec(4.0)).unwrap();
    let out_single = dir.join("trimmed_single.flac");
    run_transactional_cut(&src16, &out_single, &journal, &[seg_single], true, false);

    assert_ffmpeg_clean_decode(&ffmpeg, &out_single);
    let single_pcm = Command::new(&ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(&out_single)
        .args(["-f", "s16le", "-"])
        .output()
        .expect("decode single flac to pcm");
    assert!(single_pcm.status.success());
    let src_pcm = Command::new(&ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(&src16)
        .args(["-f", "s16le", "-"])
        .output()
        .expect("decode source flac to pcm");
    assert!(src_pcm.status.success());
    // Verify bit-for-bit identical PCM samples against the exact source sample slice.
    let slice_start_samp = full.index.boundary_pts(seg_single.start()).ticks as usize;
    let slice_end_samp = full.index.boundary_pts(seg_single.end()).ticks as usize;
    let expected_slice = &src_pcm.stdout[slice_start_samp * 4..slice_end_samp * 4];
    assert_eq!(
        single_pcm.stdout.as_slice(),
        expected_slice,
        "trimmed FLAC must preserve bit-for-bit identical PCM samples"
    );
    let single_pcm_sec = single_pcm.stdout.len() as f64 / (48_000.0 * 2.0 * 2.0);
    let single_dur = ffprobe_format_key_f64(&ffprobe, &out_single, "duration");
    let single_start = ffprobe_format_key_f64(&ffprobe, &out_single, "start_time");
    assert!(
        (single_dur - single_pcm_sec).abs() < 0.05 && (single_dur - 2.0).abs() < 0.20,
        "single-segment FLAC STREAMINFO duration={single_dur:.4}s vs decoded PCM={single_pcm_sec:.4}s"
    );
    assert!(
        single_start.abs() < 0.05,
        "single-segment FLAC start_time must be ~0.0s, got {single_start:.6}s"
    );

    // Multi-segment merged FLAC: [0.5s, 2.0s) + [4.0s, 5.5s) -> ~3.0s contiguous output.
    let seg_a = RequestedRange::new(frame_at_sec(0.5), frame_at_sec(2.0)).unwrap();
    let seg_b = RequestedRange::new(frame_at_sec(4.0), frame_at_sec(5.5)).unwrap();
    let out_merged = dir.join("merged_multi.flac");
    run_transactional_cut(&src16, &out_merged, &journal, &[seg_a, seg_b], true, false);

    assert_ffmpeg_clean_decode(&ffmpeg, &out_merged);
    let merged_pcm = Command::new(&ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(&out_merged)
        .args(["-f", "s16le", "-"])
        .output()
        .expect("decode merged flac to pcm");
    assert!(merged_pcm.status.success());
    let merged_pcm_sec = merged_pcm.stdout.len() as f64 / (48_000.0 * 2.0 * 2.0);
    let merged_dur = ffprobe_format_key_f64(&ffprobe, &out_merged, "duration");
    let merged_start = ffprobe_format_key_f64(&ffprobe, &out_merged, "start_time");
    assert!(
        (merged_dur - merged_pcm_sec).abs() < 0.05 && (merged_dur - 3.0).abs() < 0.25,
        "multi-segment FLAC STREAMINFO duration={merged_dur:.4}s vs decoded PCM={merged_pcm_sec:.4}s"
    );
    assert!(
        merged_start.abs() < 0.05,
        "multi-segment FLAC start_time must be ~0.0s, got {merged_start:.6}s"
    );

    // 2) 24-bit FLAC trim preserves 24-bit depth losslessly.
    let src24 = dir.join("source24bit.flac");
    let status24 = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000:duration=4",
            "-ac",
            "2",
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-bits_per_raw_sample",
            "24",
        ])
        .arg(&src24)
        .status()
        .expect("synthesize 24-bit flac");
    assert!(status24.success());

    let idx24 = index_media_full(&src24, &cancel).expect("index 24-bit flac");
    let n24 = idx24.index.frame_count();
    let req24 = RequestedRange::new(FrameIndex(n24 / 4), FrameIndex((n24 * 3) / 4)).unwrap();
    let out24 = dir.join("trimmed24bit.flac");
    run_transactional_cut(&src24, &out24, &journal, &[req24], true, false);
    assert_ffmpeg_clean_decode(&ffmpeg, &out24);
    let probe24 = run_ffprobe_json(&ffprobe, &out24);
    assert!(
        probe24.contains("\"bits_per_raw_sample\": \"24\""),
        "24-bit FLAC lost bit depth:\n{probe24}"
    );
    let dur24 = ffprobe_format_key_f64(&ffprobe, &out24, "duration");
    assert!(
        (dur24 - 2.0).abs() < 0.25,
        "24-bit FLAC trimmed duration {dur24:.3}s drifted from ~2.0s"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_lossless_rotation_preserves_reflected_hflip_displaymatrix_mp4_and_mkv() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };

    let dir = temp_test_dir("lossless_hflip_rotation");
    let raw_src = dir.join("quads_raw.mp4");
    let hflip_src = dir.join("quads_hflip.mp4");

    // 80x80 4-quadrant video: TL=RED, TR=GREEN, BL=BLUE, BR=YELLOW.
    let fc = "color=c=red:s=40x40:r=25:d=2[tl];\
              color=c=green:s=40x40:r=25:d=2[tr];\
              color=c=blue:s=40x40:r=25:d=2[bl];\
              color=c=yellow:s=40x40:r=25:d=2[br];\
              [tl][tr]hstack[top];[bl][br]hstack[bot];[top][bot]vstack[v]";
    let st_raw = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-filter_complex",
            fc,
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&raw_src)
        .status()
        .expect("synthesize 4-quadrant video");
    assert!(st_raw.success());

    // Apply front-camera horizontal flip display matrix (autorotated source: TL=GREEN, TR=RED, BL=YELLOW, BR=BLUE).
    let st_flip = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-noautorotate",
            "-display_hflip",
            "-i",
        ])
        .arg(&raw_src)
        .args(["-c", "copy"])
        .arg(&hflip_src)
        .status()
        .expect("apply hflip display matrix");
    assert!(st_flip.success());

    let classify = |rgb: &[u8]| -> &'static str {
        let (r, g, b) = (rgb[0], rgb[1], rgb[2]);
        if r > 180 && g > 180 && b < 80 {
            "YELLOW"
        } else if r > 180 && g < 80 && b < 80 {
            "RED"
        } else if r < 80 && g > 100 && b < 80 {
            "GREEN"
        } else if r < 80 && g < 80 && b > 180 {
            "BLUE"
        } else {
            "OTHER"
        }
    };
    let read_quads = |path: &Path| -> [&'static str; 4] {
        let raw = Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(path)
            .args(["-vframes", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .expect("decode autorotated rgb24");
        assert!(raw.status.success(), "decode failed on {}", path.display());
        assert_eq!(raw.stdout.len(), 80 * 80 * 3);
        let at = |x: usize, y: usize| -> &'static str {
            let i = (y * 80 + x) * 3;
            classify(&raw.stdout[i..i + 3])
        };
        [at(10, 10), at(70, 10), at(10, 70), at(70, 70)]
    };

    assert_eq!(
        read_quads(&hflip_src),
        ["GREEN", "RED", "YELLOW", "BLUE"],
        "sanity check: hflip source must autorotate to TL=GREEN, TR=RED, BL=YELLOW, BR=BLUE"
    );

    let cancel = AtomicBool::new(false);
    let indexed = index_media_full(&hflip_src, &cancel).expect("index hflip source");
    let enabled: Vec<_> = indexed
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(indexed.index.frame_count())).unwrap();
    let journal = dir.join("journal.tsv");

    // Rotating the hflip view [TL=GREEN, TR=RED, BL=YELLOW, BR=BLUE] clockwise must preserve the reflection:
    // +90° CW  -> [TL=YELLOW, TR=GREEN,  BL=BLUE,   BR=RED]
    // +180° CW -> [TL=BLUE,   TR=YELLOW, BL=RED,    BR=GREEN]  (pure vflip! av_display_rotation_get == 0)
    // +270° CW -> [TL=RED,    TR=BLUE,   BL=GREEN,  BR=YELLOW]
    let expectations: [(i32, [&str; 4]); 3] = [
        (90, ["YELLOW", "GREEN", "BLUE", "RED"]),
        (180, ["BLUE", "YELLOW", "RED", "GREEN"]),
        (270, ["RED", "BLUE", "GREEN", "YELLOW"]),
    ];

    for (rot_cw, expected_quads) in expectations {
        for ext in ["mp4", "mkv"] {
            let out = dir.join(format!("hflip_rot{rot_cw}.{ext}"));
            let plan = build_export_plan(
                &indexed.index,
                hflip_src.clone(),
                CutMode::KeyframeAligned,
                &[req],
                true,
                enabled.clone(),
                OutputPolicy::NewFile(out.clone()),
            )
            .expect("build hflip rotation plan");
            let stage = StageHandle::prepare(&out, journal.clone()).expect("prepare stage");
            let joins = remux_plan_to_path(
                &indexed.index,
                &plan,
                RemuxOptions {
                    rotation_cw_deg: rot_cw,
                    strip_metadata: false,
                },
                stage.part_path(),
                &cancel,
                |_| {},
            )
            .expect("remux reflected rotation");
            stage.sync_to_disk().expect("sync");
            let report = verify_staged_file(stage.part_path(), &joins).expect("verify");
            assert!(report.decoded_probe_frames >= 2);
            stage.commit(&plan.output).expect("commit");

            let actual = read_quads(&out);
            assert_eq!(
                actual, expected_quads,
                "hflip +{rot_cw}° CW in .{ext} produced wrong autorotated quadrants"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_preflight_catches_invalid_pairs_and_fixes_pass_remux_and_verify() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };

    let dir = temp_test_dir("preflight_allowlist_fixes");
    let cancel = AtomicBool::new(false);

    // Helper: assert pre-flight returns >= 1 Error with a fix, apply all error fixes,
    // verify 0 remaining errors, then run real remux_segments_to_path + verify_staged_file.
    let verify_caught_and_fixed =
        |label: &str,
         src: &Path,
         initial_enabled: Vec<StreamIndex>,
         initial_container: ContainerFormat,
         expected_container_after_fix: ContainerFormat| {
            let indexed = index_media_full(src, &cancel)
                .unwrap_or_else(|e| panic!("{label}: index_media_full failed: {e}"));
            let initial_issues = check_export_compatibility(
                &indexed.index.streams,
                &initial_enabled,
                initial_container,
            );
            let initial_errors: Vec<_> = initial_issues
                .iter()
                .filter(|i| i.severity == IssueSeverity::Error)
                .collect();
            assert!(
                !initial_errors.is_empty(),
                "{label}: expected >= 1 compatibility Error for {initial_container:?}, got {initial_issues:?}"
            );

            let mut container = initial_container;
            let mut enabled = initial_enabled;
            for err in &initial_errors {
                let fix = err
                    .fix
                    .as_ref()
                    .unwrap_or_else(|| panic!("{label}: expected a CompatibilityFix on {err:?}"));
                match fix {
                    CompatibilityFix::SwitchContainer(next) => container = *next,
                    CompatibilityFix::DisableStreams(to_drop) => {
                        enabled.retain(|idx| !to_drop.contains(idx));
                    }
                }
            }
            assert_eq!(
                container, expected_container_after_fix,
                "{label}: unexpected post-fix container"
            );
            let after_issues =
                check_export_compatibility(&indexed.index.streams, &enabled, container);
            assert!(
                !after_issues
                    .iter()
                    .any(|i| i.severity == IssueSeverity::Error),
                "{label}: compatibility errors remained after applying fixes: {after_issues:?}"
            );

            let req = RequestedRange::new(FrameIndex(0), FrameIndex(indexed.index.frame_count()))
                .expect("full range");
            let out = dir.join(format!("{label}.{}", container.ext()));
            let plan = build_export_plan(
                &indexed.index,
                src.to_path_buf(),
                CutMode::KeyframeAligned,
                &[req],
                true,
                enabled,
                OutputPolicy::NewFile(out.clone()),
            )
            .unwrap_or_else(|e| panic!("{label}: build_export_plan failed: {e}"));
            let joins = remux_segments_to_path(
                &indexed.index,
                &plan.source_path,
                &plan.segments,
                &plan.enabled_streams,
                RemuxOptions::default(),
                &out,
                &cancel,
                |_| {},
            )
            .unwrap_or_else(|e| panic!("{label}: remux_segments_to_path failed after fix: {e}"));
            let report = verify_staged_file(&out, &joins)
                .unwrap_or_else(|e| panic!("{label}: verify_staged_file failed after fix: {e}"));
            assert!(
                report.decoded_probe_frames >= 1,
                "{label}: expected decoded probe frames after fix"
            );
        };

    let srt = dir.join("sub.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,500\nHello Shear\n").unwrap();

    // 1) mov_text -> MKV (caught with Skip subtitles -> MKV remux & verify succeed).
    let mov_text_mp4 = dir.join("src_movtext.mp4");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=128x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-i",
        ])
        .arg(&srt)
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264", "-g", "25", "-pix_fmt",
            "yuv420p", "-c:a", "aac", "-c:s", "mov_text",
        ])
        .arg(&mov_text_mp4)
        .status()
        .expect("synthesize mov_text mp4");
    assert!(st.success(), "ffmpeg mov_text synthesis failed");
    let idx_mt = index_media_full(&mov_text_mp4, &cancel).expect("index mov_text mp4");
    let all_mt: Vec<StreamIndex> = idx_mt.index.streams.iter().map(|s| s.index).collect();
    verify_caught_and_fixed(
        "mov_text_to_mkv",
        &mov_text_mp4,
        all_mt,
        ContainerFormat::Mkv,
        ContainerFormat::Mkv,
    );

    // 2) AV1 -> MOV (caught with SwitchContainer(Mp4) -> MP4 remux & verify succeed).
    let av1_mp4 = dir.join("src_av1.mp4");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=128x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-c:v",
            "libaom-av1",
            "-cpu-used",
            "8",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&av1_mp4)
        .status()
        .expect("synthesize av1 mp4");
    assert!(st.success(), "ffmpeg av1 synthesis failed");
    let idx_av1 = index_media_full(&av1_mp4, &cancel).expect("index av1 mp4");
    let all_av1: Vec<StreamIndex> = idx_av1.index.streams.iter().map(|s| s.index).collect();
    verify_caught_and_fixed(
        "av1_to_mov",
        &av1_mp4,
        all_av1,
        ContainerFormat::Mov,
        ContainerFormat::Mp4,
    );

    // 3) Subtitle-only -> MKV (blocked with Error, fix: None; re-enabling video passes remux+verify).
    let srt_mkv = dir.join("src_srt.mkv");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=128x96:r=25:d=2",
            "-i",
        ])
        .arg(&srt)
        .args([
            "-map", "0:v", "-map", "1:s", "-c:v", "libx264", "-g", "25", "-pix_fmt", "yuv420p",
            "-c:s", "subrip",
        ])
        .arg(&srt_mkv)
        .status()
        .expect("synthesize srt mkv");
    assert!(st.success(), "ffmpeg srt mkv synthesis failed");
    let idx_srt = index_media_full(&srt_mkv, &cancel).expect("index srt mkv");
    let sub_idx = idx_srt
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Subtitle)
        .expect("subtitle stream present")
        .index;
    let sub_only_issues =
        check_export_compatibility(&idx_srt.index.streams, &[sub_idx], ContainerFormat::Mkv);
    assert!(
        sub_only_issues
            .iter()
            .any(|i| i.severity == IssueSeverity::Error && i.fix.is_none()),
        "subtitle-only MKV must return Error with fix: None, got {sub_only_issues:?}"
    );

    // 4) TTF attachment -> MP4 & MOV (caught with Skip data tracks -> MP4/MOV remux & verify succeed).
    let dummy_ttf = dir.join("font.ttf");
    std::fs::write(&dummy_ttf, [0u8, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    let att_mkv = dir.join("src_att.mkv");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=yellow:s=128x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-attach",
        ])
        .arg(&dummy_ttf)
        .args([
            "-metadata:s:t",
            "mimetype=application/x-truetype-font",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&att_mkv)
        .status()
        .expect("synthesize ttf attachment mkv");
    assert!(st.success(), "ffmpeg ttf attachment synthesis failed");
    let idx_att = index_media_full(&att_mkv, &cancel).expect("index ttf attachment mkv");
    let all_att: Vec<StreamIndex> = idx_att.index.streams.iter().map(|s| s.index).collect();
    assert!(
        idx_att
            .index
            .streams
            .iter()
            .any(|s| s.kind == StreamKind::Data && !s.is_telemetry),
        "expected non-telemetry attachment stream in indexed MKV"
    );
    verify_caught_and_fixed(
        "ttf_att_to_mp4",
        &att_mkv,
        all_att.clone(),
        ContainerFormat::Mp4,
        ContainerFormat::Mp4,
    );
    verify_caught_and_fixed(
        "ttf_att_to_mov",
        &att_mkv,
        all_att,
        ContainerFormat::Mov,
        ContainerFormat::Mov,
    );

    // 5) QuickTime tmcd data track -> MP4 & MOV (caught with Skip data tracks -> remux & verify succeed).
    let tmcd_mov = dir.join("src_tmcd.mov");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=cyan:s=128x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-timecode",
            "01:00:00:00",
        ])
        .arg(&tmcd_mov)
        .status()
        .expect("synthesize tmcd mov");
    assert!(st.success(), "ffmpeg tmcd synthesis failed");
    let idx_tmcd = index_media_full(&tmcd_mov, &cancel).expect("index tmcd mov");
    let all_tmcd: Vec<StreamIndex> = idx_tmcd.index.streams.iter().map(|s| s.index).collect();
    verify_caught_and_fixed(
        "tmcd_to_mp4",
        &tmcd_mov,
        all_tmcd.clone(),
        ContainerFormat::Mp4,
        ContainerFormat::Mp4,
    );
    verify_caught_and_fixed(
        "tmcd_to_mov",
        &tmcd_mov,
        all_tmcd,
        ContainerFormat::Mov,
        ContainerFormat::Mov,
    );

    // 6) WavPack audio -> MP4 & MOV (caught with Use MKV -> MKV remux & verify succeed).
    let wv_mkv = dir.join("src_wavpack.mkv");
    let st = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=magenta:s=128x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "wavpack",
        ])
        .arg(&wv_mkv)
        .status()
        .expect("synthesize wavpack mkv");
    assert!(st.success(), "ffmpeg wavpack synthesis failed");
    let idx_wv = index_media_full(&wv_mkv, &cancel).expect("index wavpack mkv");
    let all_wv: Vec<StreamIndex> = idx_wv.index.streams.iter().map(|s| s.index).collect();
    verify_caught_and_fixed(
        "wavpack_to_mp4",
        &wv_mkv,
        all_wv.clone(),
        ContainerFormat::Mp4,
        ContainerFormat::Mkv,
    );
    verify_caught_and_fixed(
        "wavpack_to_mov",
        &wv_mkv,
        all_wv,
        ContainerFormat::Mov,
        ContainerFormat::Mkv,
    );

    // 7) Unlisted video codecs h263 and msmpeg4v2 -> MP4 (caught with Use MKV -> MKV remux & verify succeed).
    // FFmpeg's H.263 encoder flags every packet as a keyframe, so only an all-intra H.263 stream
    // starts the verify's seek near the end on a frame the decoder can start from.
    for (name, vcodec, gop) in [("h263", "h263", "1"), ("msmpeg4v2", "msmpeg4v2", "25")] {
        let src = dir.join(format!("src_{name}.mkv"));
        let st = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=orange:s=128x96:r=25:d=2",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:r=48000:d=2",
                "-c:v",
                vcodec,
                "-g",
                gop,
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&src)
            .status()
            .unwrap_or_else(|e| panic!("synthesize {name} mkv: {e}"));
        assert!(st.success(), "ffmpeg {name} synthesis failed");
        let idx = index_media_full(&src, &cancel)
            .unwrap_or_else(|e| panic!("index {name} mkv failed: {e}"));
        let all: Vec<StreamIndex> = idx.index.streams.iter().map(|s| s.index).collect();
        verify_caught_and_fixed(
            &format!("{name}_to_mp4"),
            &src,
            all,
            ContainerFormat::Mp4,
            ContainerFormat::Mkv,
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_audio_attached_pic_extracts_embedded_cover_art() {
    if !ensure_media_runtime() {
        return;
    }
    let cancel = AtomicBool::new(false);

    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("cover_art_mp3");
    let cover_png = dir.join("cover.png");
    let st_png = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=teal:s=64x64:d=1",
            "-frames:v",
            "1",
        ])
        .arg(&cover_png)
        .status()
        .expect("synthesize cover png");
    assert!(st_png.success(), "ffmpeg cover png synthesis failed");

    let mp3_with_art = dir.join("track_with_cover.mp3");
    let st_mp3 = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-i",
        ])
        .arg(&cover_png)
        .args([
            "-map",
            "0:a:0",
            "-map",
            "1:v:0",
            "-c:a",
            "libmp3lame",
            "-c:v",
            "png",
            "-disposition:v:0",
            "attached_pic",
            "-id3v2_version",
            "3",
        ])
        .arg(&mp3_with_art)
        .status()
        .expect("synthesize mp3 with attached cover art");
    assert!(st_mp3.success(), "ffmpeg mp3 cover art synthesis failed");

    let indexed = index_media_full(&mp3_with_art, &cancel).expect("index synthesized cover MP3");
    assert!(!indexed.has_video());
    let art = indexed
        .cover_art
        .as_ref()
        .expect("expected cover art from synthesized MP3");
    assert_eq!(art.format, CoverArtFormat::Png);
    assert!(art.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(art.bytes.len() > 64);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_speed_2x_pitched_preserves_video_and_scales_duration() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let src_video_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)
        .expect("source video stream")
        .codec_name
        .clone();
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let seg = RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap();

    let dir = temp_test_dir("speed_2x_pitched");
    let out = dir.join("vfr-2x-pitched.mp4");
    let plan = build_export_plan(
        &full.index,
        clip.clone(),
        CutMode::KeyframeAligned,
        &[seg],
        true,
        enabled,
        OutputPolicy::NewFile(out.clone()),
    )
    .expect("build plan for 2x pitched speed");

    let orig_sec = (full
        .index
        .boundary_pts(plan.segments[0].effective_end)
        .to_seconds()
        - full
            .index
            .boundary_pts(plan.segments[0].effective_start)
            .to_seconds())
    .max(0.0);
    let expected_sec = orig_sec / 2.0;

    let mut last_prog = 0.0;
    let joins = remux_segments_with_speed(
        &full.index,
        &plan.source_path,
        &plan.segments,
        &plan.enabled_streams,
        SpeedRemuxOptions {
            rotation_cw_deg: 0,
            strip_metadata: false,
            speed: ExportSpeed::Double,
            audio_policy: SpeedAudioPolicy::PitchPreserved,
        },
        &out,
        &cancel,
        |p| {
            if p > last_prog {
                last_prog = p;
            }
        },
    )
    .expect("remux_segments_with_speed 2x pitched");
    assert!(
        last_prog >= 0.99,
        "expected completion progress, got {last_prog}"
    );

    let report = verify_staged_file(&out, &joins).expect("verify 2x pitched output");
    assert!(report.decoded_probe_frames >= 2);
    let actual_sec = report.duration_us as f64 / 1_000_000.0;
    assert!(
        (actual_sec - expected_sec).abs() < 0.45,
        "2x pitched duration {actual_sec:.3}s drifted from expected {expected_sec:.3}s (orig {orig_sec:.3}s)"
    );

    let reindexed = index_media_fast(&out, &cancel).expect("reindex 2x pitched output");
    let out_video = reindexed
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)
        .expect("output video stream");
    assert_eq!(out_video.codec_name, src_video_codec);
    assert!(
        reindexed
            .index
            .streams
            .iter()
            .any(|s| s.kind == StreamKind::Audio),
        "2x pitched export must retain audio stream"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_speed_4x_muted_timelapse_drops_audio_and_scales_duration() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let src_video_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)
        .expect("source video stream")
        .codec_name
        .clone();
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let seg = RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap();

    let dir = temp_test_dir("speed_4x_muted");
    let out = dir.join("vfr-4x-muted.mp4");
    let plan = build_export_plan(
        &full.index,
        clip.clone(),
        CutMode::KeyframeAligned,
        &[seg],
        true,
        enabled,
        OutputPolicy::NewFile(out.clone()),
    )
    .expect("build plan for 4x muted timelapse");

    let orig_sec = (full
        .index
        .boundary_pts(plan.segments[0].effective_end)
        .to_seconds()
        - full
            .index
            .boundary_pts(plan.segments[0].effective_start)
            .to_seconds())
    .max(0.0);
    let expected_sec = orig_sec / 4.0;

    let mut last_prog = 0.0;
    let joins = remux_segments_with_speed(
        &full.index,
        &plan.source_path,
        &plan.segments,
        &plan.enabled_streams,
        SpeedRemuxOptions {
            rotation_cw_deg: 0,
            strip_metadata: false,
            speed: ExportSpeed::Quad,
            audio_policy: SpeedAudioPolicy::Mute,
        },
        &out,
        &cancel,
        |p| {
            if p > last_prog {
                last_prog = p;
            }
        },
    )
    .expect("remux_segments_with_speed 4x muted");
    assert!(
        last_prog >= 0.99,
        "expected completion progress, got {last_prog}"
    );

    let report = verify_staged_file(&out, &joins).expect("verify 4x muted output");
    assert!(report.decoded_probe_frames >= 2);
    let actual_sec = report.duration_us as f64 / 1_000_000.0;
    assert!(
        (actual_sec - expected_sec).abs() < 0.35,
        "4x muted duration {actual_sec:.3}s drifted from expected {expected_sec:.3}s (orig {orig_sec:.3}s)"
    );

    let reindexed = index_media_fast(&out, &cancel).expect("reindex 4x muted output");
    let out_video = reindexed
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)
        .expect("output video stream");
    assert_eq!(out_video.codec_name, src_video_codec);
    assert_eq!(
        reindexed
            .index
            .streams
            .iter()
            .filter(|s| s.kind == StreamKind::Audio)
            .count(),
        0,
        "4x muted timelapse must contain zero audio streams"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_speed_half_x_slowmo_doubles_duration() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let kf = full.index.keyframes();
    assert!(kf.len() >= 3, "expected at least 3 keyframes in fixture");
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let seg = RequestedRange::new(kf[0], kf[2]).unwrap();

    let dir = temp_test_dir("speed_half_x");
    let out = dir.join("vfr-0.5x-slowmo.mp4");
    let plan = build_export_plan(
        &full.index,
        clip.clone(),
        CutMode::KeyframeAligned,
        &[seg],
        true,
        enabled,
        OutputPolicy::NewFile(out.clone()),
    )
    .expect("build plan for 0.5x slowmo");

    let orig_sec = (full
        .index
        .boundary_pts(plan.segments[0].effective_end)
        .to_seconds()
        - full
            .index
            .boundary_pts(plan.segments[0].effective_start)
            .to_seconds())
    .max(0.0);
    let expected_sec = orig_sec * 2.0;

    let mut last_prog = 0.0;
    let joins = remux_segments_with_speed(
        &full.index,
        &plan.source_path,
        &plan.segments,
        &plan.enabled_streams,
        SpeedRemuxOptions {
            rotation_cw_deg: 0,
            strip_metadata: false,
            speed: ExportSpeed::Half,
            audio_policy: SpeedAudioPolicy::PitchPreserved,
        },
        &out,
        &cancel,
        |p| {
            if p > last_prog {
                last_prog = p;
            }
        },
    )
    .expect("remux_segments_with_speed 0.5x");
    assert!(
        last_prog >= 0.99,
        "expected completion progress, got {last_prog}"
    );

    let report = verify_staged_file(&out, &joins).expect("verify 0.5x slowmo output");
    assert!(report.decoded_probe_frames >= 2);
    let actual_sec = report.duration_us as f64 / 1_000_000.0;
    assert!(
        (actual_sec - expected_sec).abs() < 0.55,
        "0.5x slowmo duration {actual_sec:.3}s drifted from expected {expected_sec:.3}s (orig {orig_sec:.3}s)"
    );

    let reindexed = index_media_fast(&out, &cancel).expect("reindex 0.5x slowmo output");
    assert!(
        reindexed
            .index
            .streams
            .iter()
            .any(|s| s.kind == StreamKind::Audio),
        "0.5x pitch-preserved export must retain audio stream"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_concat_two_clips_lossless_and_cold_seek_at_join() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let kf = full.index.keyframes();
    assert!(kf.len() >= 4, "expected at least 4 keyframes in fixture");
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();

    let dir = temp_test_dir("concat_two_clips");
    let part_a = dir.join("part_a.mp4");
    let part_b = dir.join("part_b.mp4");
    let merged = dir.join("merged.mp4");

    let seg_a = RequestedRange::new(kf[0], kf[2]).unwrap();
    let seg_b = RequestedRange::new(kf[2], FrameIndex(full.index.frame_count())).unwrap();

    for (seg, dst) in [(seg_a, &part_a), (seg_b, &part_b)] {
        let plan = build_export_plan(
            &full.index,
            clip.clone(),
            CutMode::KeyframeAligned,
            &[seg],
            true,
            enabled.clone(),
            OutputPolicy::NewFile(dst.clone()),
        )
        .expect("build part plan");
        remux_plan_to_path(
            &full.index,
            &plan,
            RemuxOptions::default(),
            dst,
            &cancel,
            |_| {},
        )
        .expect("remux part clip");
    }

    let rep_a = verify_staged_file(&part_a, &[]).expect("verify part_a");
    let rep_b = verify_staged_file(&part_b, &[]).expect("verify part_b");
    let dur_a = rep_a.duration_us as f64 / 1_000_000.0;
    let dur_b = rep_b.duration_us as f64 / 1_000_000.0;

    let mut last_prog = 0.0;
    let joins = concat_files_to_path(
        &[part_a, part_b],
        ConcatOptions::default(),
        &merged,
        &cancel,
        |p| {
            if p > last_prog {
                last_prog = p;
            }
        },
    )
    .expect("concat_files_to_path");

    assert_eq!(
        joins.len(),
        1,
        "two merged files must report one join timestamp"
    );
    assert!(
        last_prog >= 0.99,
        "expected completion progress, got {last_prog}"
    );
    assert!(
        (joins[0] - dur_a).abs() < 0.35,
        "join time {:.3}s drifted from part_a duration {dur_a:.3}s",
        joins[0]
    );

    let merged_report = verify_staged_file(&merged, &joins).expect("verify merged output at join");
    assert!(
        merged_report.decoded_probe_frames >= 2,
        "cold-seek verify must decode start and join frame"
    );
    let merged_dur = merged_report.duration_us as f64 / 1_000_000.0;
    let expected_sum = dur_a + dur_b;
    assert!(
        (merged_dur - expected_sum).abs() < 0.45,
        "merged duration {merged_dur:.3}s drifted from sum {expected_sum:.3}s ({dur_a:.3}s + {dur_b:.3}s)"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// One number per `entries` field of each `section` ffprobe reports for the stream `select`.
fn ffprobe_columns(
    ffprobe: &Path,
    media: &Path,
    select: &str,
    section: &str,
    entries: &[&str],
) -> Vec<Vec<f64>> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", select, "-show_entries"])
        .arg(format!("{section}={}", entries.join(",")))
        .args(["-of", "compact=p=0"])
        .arg(media)
        .output()
        .expect("run ffprobe");
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "ffprobe {section}s of {} reported: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("ffprobe utf8")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            entries
                .iter()
                .map(|key| {
                    line.split('|')
                        .find_map(|field| field.trim().strip_prefix(&format!("{key}=")))
                        .and_then(|value| value.parse().ok())
                        .unwrap_or_else(|| panic!("ffprobe line lacks {key}: {line}"))
                })
                .collect()
        })
        .collect()
}

#[test]
fn golden_concat_plays_each_clip_back_to_back_with_no_gap_at_any_join() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };
    let Some(ffprobe) = ffprobe_cli() else {
        return;
    };
    const COPIES: usize = 8;
    // Within one tick of the coarsest stream time base the fixture uses.
    const TOLERANCE_SEC: f64 = 0.001;

    let cancel = AtomicBool::new(false);
    let clip_sec = verify_staged_file(&clip, &[])
        .expect("verify fixture")
        .duration_us as f64
        / 1_000_000.0;
    let dir = temp_test_dir("concat_back_to_back");
    let merged = dir.join("merged.mp4");
    let joins = concat_files_to_path(
        &vec![clip.clone(); COPIES],
        ConcatOptions::default(),
        &merged,
        &cancel,
        |_| {},
    )
    .expect("concat_files_to_path");

    let starts: Vec<f64> = (0..COPIES).map(|j| j as f64 * clip_sec).collect();
    assert_eq!(joins.len(), COPIES - 1);
    for (got, want) in joins.iter().zip(&starts[1..]) {
        assert!(
            (got - want).abs() < TOLERANCE_SEC,
            "join at {got:.6}s, not where the clip before it ends ({want:.6}s): {joins:?}"
        );
    }

    // Every decoded video frame and audio frame of the merge is a frame of the clip, shifted by
    // whole clip lengths: no gap, no overlap and no drift between picture and sound at any join.
    for (select, what) in [("v:0", "video"), ("a:0", "audio")] {
        let pts = |media: &Path| -> Vec<f64> {
            ffprobe_columns(&ffprobe, media, select, "frame", &["pts_time"])
                .into_iter()
                .map(|row| row[0])
                .collect()
        };
        let clip_pts = pts(&clip);
        let merged_pts = pts(&merged);
        assert_eq!(
            merged_pts.len(),
            COPIES * clip_pts.len(),
            "merged {what} frame count"
        );
        for (frame, (got, want)) in merged_pts
            .iter()
            .zip(
                starts
                    .iter()
                    .flat_map(|s| clip_pts.iter().map(move |p| s + p)),
            )
            .enumerate()
        {
            assert!(
                (got - want).abs() < TOLERANCE_SEC,
                "{what} frame {frame} at {got:.6}s, expected {want:.6}s"
            );
        }

        let dts: Vec<f64> = ffprobe_columns(&ffprobe, &merged, select, "packet", &["dts_time"])
            .into_iter()
            .map(|row| row[0])
            .collect();
        assert!(
            dts.windows(2).all(|w| w[1] > w[0]),
            "{what} packet DTS must strictly increase"
        );
    }

    let merged_sec = verify_staged_file(&merged, &joins)
        .expect("verify merged output at every join")
        .duration_us as f64
        / 1_000_000.0;
    let expected_sec = COPIES as f64 * clip_sec;
    assert!(
        (merged_sec - expected_sec).abs() < TOLERANCE_SEC,
        "merged duration {merged_sec:.6}s, expected {expected_sec:.6}s"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The Merge panel's entry for `path`, from the same probes the app runs.
fn merge_entry(path: &Path) -> MergeClipEntry {
    let media = index_media_fast(path, &AtomicBool::new(false)).expect("index clip");
    let hidden = hidden_frames(path).expect("probe hidden frames");
    MergeClipEntry {
        duration_sec: media.index.duration.to_seconds(),
        file_bytes: std::fs::metadata(path).expect("clip size").len(),
        has_video: media.has_video(),
        hidden_lead_in_frames: hidden.lead_in,
        hidden_trailing_frames: hidden.trailing,
        ..MergeClipEntry::from_streams(path.to_path_buf(), &media.index.streams)
    }
}

fn run_ffmpeg(ffmpeg: &Path, args: &[&str]) {
    let out = Command::new(ffmpeg)
        .args(["-v", "error", "-y"])
        .args(args)
        .output()
        .expect("run ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// One `key` value per packet or frame of `select`, as ffprobe prints it ("N/A" when absent).
fn ffprobe_strings(
    ffprobe: &Path,
    media: &Path,
    select: &str,
    section: &str,
    key: &str,
) -> Vec<String> {
    let out = Command::new(ffprobe)
        .args(["-v", "fatal", "-select_streams", select, "-show_entries"])
        .arg(format!("{section}={key}"))
        .args(["-of", "csv=p=0"])
        .arg(media)
        .output()
        .expect("run ffprobe");
    assert!(out.status.success(), "ffprobe {}", media.display());
    String::from_utf8(out.stdout)
        .expect("ffprobe utf8")
        .lines()
        .map(|line| line.trim().trim_end_matches(',').to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

fn ffprobe_numbers(
    ffprobe: &Path,
    media: &Path,
    select: &str,
    section: &str,
    key: &str,
) -> Vec<f64> {
    ffprobe_strings(ffprobe, media, select, section, key)
        .iter()
        .map(|v| {
            v.parse()
                .unwrap_or_else(|_| panic!("{key} {v:?} in {}", media.display()))
        })
        .collect()
}

#[test]
fn golden_concat_matroska_b_frames_and_audio_priming_join_without_gaps_or_drift() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    const COPIES: usize = 3;
    const SAMPLE_RATE: f64 = 48_000.0;
    // Matroska keeps timestamps in whole milliseconds.
    const TOLERANCE_SEC: f64 = 0.0015;

    for audio in ["aac", "libopus"] {
        let dir = temp_test_dir(&format!("concat_mkv_{audio}"));
        let clip = dir.join("clip.mkv");
        run_ffmpeg(
            &ffmpeg,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "4",
                "-c:v",
                "libx264",
                "-g",
                "50",
                "-bf",
                "2",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                audio,
                "-shortest",
                clip.to_str().unwrap(),
            ],
        );
        // What Matroska makes of B-frames and priming: the first packets carry no DTS, and the
        // audio starts before the picture.
        let clip_dts = ffprobe_strings(&ffprobe, &clip, "v:0", "packet", "dts");
        assert_eq!(clip_dts[..2], ["N/A", "N/A"], "{audio}: {clip_dts:?}");
        let clip_audio_start = ffprobe_numbers(&ffprobe, &clip, "a:0", "packet", "pts_time")[0];
        assert!(
            clip_audio_start < 0.0,
            "{audio} priming starts at {clip_audio_start}"
        );

        let clip_video = ffprobe_numbers(&ffprobe, &clip, "v:0", "frame", "pts_time");
        let clip_sec = clip_video.last().unwrap() + 0.04;

        let cancel = AtomicBool::new(false);
        let merged = dir.join("merged.mkv");
        let joins = concat_files_to_path(
            &vec![clip.clone(); COPIES],
            ConcatOptions::default(),
            &merged,
            &cancel,
            |_| {},
        )
        .expect("concat_files_to_path");
        assert_eq!(joins.len(), COPIES - 1);
        for (j, got) in joins.iter().enumerate() {
            let want = (j + 1) as f64 * clip_sec;
            assert!(
                (got - want).abs() < TOLERANCE_SEC,
                "{audio}: join {j} at {got:.6}s, not where the picture before it ends ({want:.6}s)"
            );
        }

        // Every frame of every copy, in display order, shifted by whole clip lengths: no video
        // gap at a join, and no display timestamp ever goes backwards.
        let merged_video = ffprobe_numbers(&ffprobe, &merged, "v:0", "frame", "pts_time");
        assert_eq!(merged_video.len(), COPIES * clip_video.len(), "{audio}");
        for (i, got) in merged_video.iter().enumerate() {
            let want = clip_video[i % clip_video.len()] + (i / clip_video.len()) as f64 * clip_sec;
            assert!(
                (got - want).abs() < TOLERANCE_SEC,
                "{audio}: video frame {i} at {got:.6}s, expected {want:.6}s"
            );
        }
        assert!(
            merged_video.windows(2).all(|w| w[1] > w[0]),
            "{audio}: display timestamps go backwards"
        );
        let packet_pts = ffprobe_numbers(&ffprobe, &merged, "v:0", "packet", "pts_time");
        let mut sorted = packet_pts.clone();
        sorted.sort_by(f64::total_cmp);
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            packet_pts.len(),
            "{audio}: two packets share a PTS"
        );
        let dts: Vec<f64> = ffprobe_strings(&ffprobe, &merged, "v:0", "packet", "dts_time")
            .iter()
            .filter_map(|v| v.parse().ok())
            .collect();
        assert!(
            dts.windows(2).all(|w| w[1] > w[0]),
            "{audio}: packet DTS must strictly increase"
        );

        // The sound runs on without a gap or an overlap, so it cannot drift from the picture,
        // and each copy's sound starts at its join.
        let audio_pts = ffprobe_numbers(&ffprobe, &merged, "a:0", "frame", "pts_time");
        let audio_samples = ffprobe_numbers(&ffprobe, &merged, "a:0", "frame", "nb_samples");
        for (i, w) in audio_pts.windows(2).enumerate() {
            let end = w[0] + audio_samples[i] / SAMPLE_RATE;
            assert!(
                (w[1] - end).abs() < TOLERANCE_SEC,
                "{audio}: audio frame {} starts at {:.6}s, the one before ends at {end:.6}s",
                i + 1,
                w[1]
            );
        }
        for join in &joins {
            let first = audio_pts
                .iter()
                .find(|&&p| p > join - TOLERANCE_SEC)
                .expect("audio after the join");
            assert!(
                (first - join).abs() < TOLERANCE_SEC,
                "{audio}: sound after the join at {join:.6}s starts at {first:.6}s"
            );
        }

        let decode = Command::new(&ffmpeg)
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&merged)
            .args(["-f", "null", "-"])
            .output()
            .expect("decode merged");
        assert!(
            decode.status.success(),
            "{audio}: {}",
            String::from_utf8_lossy(&decode.stderr)
        );
        let merged_sec = verify_staged_file(&merged, &joins)
            .expect("verify merged output at every join")
            .duration_us as f64
            / 1_000_000.0;
        let last_clip_sec = audio_pts.last().unwrap() + audio_samples.last().unwrap() / SAMPLE_RATE
            - joins.last().unwrap();
        // The output keeps the first copy's priming before 0, as the clip itself does.
        let expected_sec = joins.last().unwrap() + last_clip_sec.max(clip_sec) - clip_audio_start;
        // The container also counts the padding the final packet discards, under one packet.
        let packet_sec = 1024.0 / SAMPLE_RATE;
        assert!(
            merged_sec > expected_sec - TOLERANCE_SEC
                && merged_sec < expected_sec + packet_sec + TOLERANCE_SEC,
            "{audio}: merged duration {merged_sec:.6}s, expected {expected_sec:.6}s"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn golden_concat_refuses_a_lead_in_its_output_cannot_hide() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("concat_mid_gop");
    let long = dir.join("long.mp4");
    run_ffmpeg(
        &ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "8",
            "-c:v",
            "libx264",
            "-g",
            "50",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            long.to_str().unwrap(),
        ],
    );
    // A copy trim from 1s, between the keyframes at 0s and 2s, keeps the GOP's first second
    // for the decoder and hides it behind an edit list.
    let trimmed = dir.join("trimmed.mp4");
    run_ffmpeg(
        &ffmpeg,
        &[
            "-ss",
            "1.0",
            "-i",
            long.to_str().unwrap(),
            "-t",
            "4",
            "-c",
            "copy",
            trimmed.to_str().unwrap(),
        ],
    );
    let flagged = ffprobe_strings(&ffprobe, &trimmed, "v:0", "packet", "flags")
        .iter()
        .filter(|f| f.contains('D'))
        .count();
    assert!(flagged > 0, "the trim hides no lead-in frames");
    assert_eq!(
        hidden_frames(&trimmed).expect("probe trimmed"),
        HiddenFrames {
            lead_in: u32::try_from(flagged).unwrap(),
            trailing: 0
        }
    );

    // A B-frame MP4 decodes from before 0 only to reorder: it presents its first frame at 0
    // and hides nothing.
    for plain in std::iter::once(long.clone()).chain(ensure_vfr_h264_fixture()) {
        let first_dts = ffprobe_numbers(&ffprobe, &plain, "v:0", "packet", "dts_time")[0];
        assert!(first_dts < 0.0, "{} first DTS {first_dts}", plain.display());
        assert_eq!(
            hidden_frames(&plain).expect("probe plain"),
            HiddenFrames::default(),
            "{}",
            plain.display()
        );
    }

    // The same clips in a Matroska file, as a mixed-container merge queues them.
    let long_mkv = dir.join("long.mkv");
    run_ffmpeg(
        &ffmpeg,
        &[
            "-i",
            long.to_str().unwrap(),
            "-c",
            "copy",
            long_mkv.to_str().unwrap(),
        ],
    );
    let entry = merge_entry;
    let cancel = AtomicBool::new(false);
    let merge = |order: &[&PathBuf], output: &Path| {
        let sources: Vec<PathBuf> = order.iter().map(|p| (*p).clone()).collect();
        concat_files_to_path(&sources, ConcatOptions::default(), output, &cancel, |_| {})
    };
    let presented = |media: &Path| ffprobe_numbers(&ffprobe, media, "v:0", "frame", "pts_time");

    // First in an MP4-family output, the output's own edit list hides the lead-in as the
    // source's did.
    let order = [&trimmed, &long];
    assert!(check_merge_compatibility(&[entry(&trimmed), entry(&long)], None).ready);
    for ext in ["mp4", "mov", "m4v"] {
        let first = dir.join(format!("trimmed-first.{ext}"));
        assert!(
            check_merge_compatibility(&[entry(&trimmed), entry(&long)], Some(&first)).ready,
            "{ext}"
        );
        merge(&order, &first).unwrap_or_else(|e| panic!("a trimmed first clip merges: {e}"));
        let merged = presented(&first);
        assert_eq!(
            merged.len(),
            presented(&trimmed).len() + presented(&long).len(),
            "{ext}"
        );
        assert!(merged.windows(2).all(|w| w[1] > w[0]), "{ext}");
    }

    // Anywhere later nothing can hide them, so the merge refuses, names the clip, and offers the
    // first position.
    let second = dir.join("trimmed-second.mp4");
    let compat = check_merge_compatibility(&[entry(&long), entry(&trimmed)], Some(&second));
    assert!(compat.errors[0].contains("Move it first"), "{compat:?}");
    let err = merge(&[&long, &trimmed], &second)
        .expect_err("a trimmed later clip would play its hidden lead-in");
    assert!(
        err.to_string().contains("clip 2 starts between keyframes")
            && err.to_string().contains("Move it first"),
        "{err}"
    );
    assert!(!second.exists());

    // Matroska has no edit list, so it would play the lead-in in any position: a mixed-container
    // merge, which writes MKV, and a merge the user sends to an .mkv both refuse, and leave no file.
    for (order, output, chosen) in [
        ([&trimmed, &long_mkv], "mixed-first.mkv", false),
        ([&trimmed, &long], "mp4s-first.mkv", true),
        ([&long, &trimmed], "mp4s-second.mkv", true),
    ] {
        let output = dir.join(output);
        let position = 1 + order.iter().position(|p| *p == &trimmed).unwrap();
        let entries: Vec<MergeClipEntry> = order.iter().map(|p| entry(p)).collect();
        let compat = check_merge_compatibility(&entries, chosen.then_some(output.as_path()));
        assert_eq!(compat.suggested_container == ContainerFormat::Mkv, !chosen);
        assert_eq!(
            compat.errors,
            [format!(
                "trimmed.mp4 starts between keyframes ({flagged} hidden lead-in frames); MKV \
                 cannot hide lead-in frames. Re-export it to start on a keyframe."
            )],
            "{}",
            output.display()
        );
        let err = merge(&order, &output).expect_err("MKV would play the hidden lead-in");
        assert!(
            err.to_string().contains(&format!(
                "clip {position} starts between keyframes ({flagged} hidden lead-in frames); MKV \
                 cannot hide lead-in frames. Re-export it to start on a keyframe"
            )),
            "{err}"
        );
        assert!(!err.to_string().contains("Move it first"), "{err}");
        assert!(!output.exists(), "{}", output.display());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Shortens the first track's edit list, the video in an FFmpeg MP4 written with `+faststart`,
/// to `seconds`, as a trim that rewrites only the edit list leaves it.
fn shorten_video_edit_list(path: &Path, seconds: f64) {
    let mut bytes = std::fs::read(path).expect("read mp4");
    let find = |tag: &[u8], from: usize| {
        from + bytes[from..]
            .windows(4)
            .position(|w| w == tag)
            .unwrap_or_else(|| panic!("no {} box", String::from_utf8_lossy(tag)))
    };
    let be32 = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let mvhd = find(b"mvhd", 0);
    let elst = find(b"elst", find(b"trak", 0));
    assert_eq!(bytes[mvhd + 4], 0, "mvhd version 0");
    assert_eq!(bytes[elst + 4], 0, "elst version 0");
    assert_eq!(be32(elst + 8), 1, "one edit");
    let timescale = f64::from(be32(mvhd + 16));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let duration = (seconds * timescale).round() as u32;
    bytes[elst + 12..elst + 16].copy_from_slice(&duration.to_be_bytes());
    std::fs::write(path, bytes).expect("write mp4");
}

#[test]
fn golden_concat_refuses_a_clip_that_ends_between_keyframes_in_any_position() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("concat_trailing_gop");
    let long = dir.join("long.mp4");
    run_ffmpeg(
        &ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "8",
            "-c:v",
            "libx264",
            "-g",
            "50",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            long.to_str().unwrap(),
        ],
    );
    // An edit list cut to 3.3s, between the keyframes at 2s and 4s, as phone and QuickTime trims
    // write, keeps the GOP's rest for the decoder and hides it.
    let tail = dir.join("tail.mp4");
    std::fs::copy(&long, &tail).expect("copy long");
    shorten_video_edit_list(&tail, 3.3);
    let flagged = ffprobe_strings(&ffprobe, &tail, "v:0", "packet", "flags")
        .iter()
        .filter(|f| f.contains('D'))
        .count();
    assert!(flagged > 0, "the edit list hides no trailing frames");
    assert_eq!(
        hidden_frames(&tail).expect("probe tail"),
        HiddenFrames {
            lead_in: 0,
            trailing: u32::try_from(flagged).unwrap()
        }
    );
    assert_eq!(
        hidden_frames(&long).expect("probe long"),
        HiddenFrames::default()
    );

    // No position hides them: the next clip, or the output's end, follows them.
    let cancel = AtomicBool::new(false);
    for (order, clip) in [
        ([tail.clone(), long.clone()], 1),
        ([long.clone(), tail.clone()], 2),
    ] {
        let out = dir.join(format!("tail-{clip}.mp4"));
        let err = concat_files_to_path(&order, ConcatOptions::default(), &out, &cancel, |_| {})
            .expect_err("a clip that ends between keyframes would play its hidden frames");
        let msg = err.to_string();
        assert!(
            msg.contains(&format!(
                "clip {clip} ends between keyframes ({flagged} hidden trailing frames)"
            )),
            "{msg}"
        );
        assert!(!msg.contains("Move it first"), "{msg}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Decodes the first audio stream of `media` to interleaved `pcm` samples (`s16le`, `s24le` or
/// `s32le`), asserting FFmpeg prints nothing while it does.
fn decode_pcm(ffmpeg: &Path, media: &Path, pcm: &str) -> Vec<u8> {
    let out = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(media)
        .args(["-map", "0:a:0", "-f", pcm, "-"])
        .output()
        .expect("run ffmpeg pcm decode");
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "decoding {} to {pcm}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// What `ffmpeg -xerror` reports decoding `media`: its exit code and every stderr line.
fn strict_decode(ffmpeg: &Path, media: &Path) -> (Option<i32>, Vec<String>) {
    let out = Command::new(ffmpeg)
        .args(["-v", "error", "-xerror", "-i"])
        .arg(media)
        .args(["-f", "null", "-"])
        .output()
        .expect("run ffmpeg -xerror decode");
    let lines = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::to_owned)
        .filter(|line| !line.trim().is_empty())
        .collect();
    (out.status.code(), lines)
}

/// The total sample count and MD5 that the STREAMINFO of `media`'s FLAC stream declares, read
/// from a stream copy into native FLAC, which writes the header it was given.
fn flac_streaminfo(ffmpeg: &Path, media: &Path, scratch: &Path) -> (u64, String) {
    run_ffmpeg(
        ffmpeg,
        &[
            "-i",
            media.to_str().unwrap(),
            "-map",
            "0:a:0",
            "-c",
            "copy",
            scratch.to_str().unwrap(),
        ],
    );
    let bytes = std::fs::read(scratch).expect("read copied flac");
    let _ = std::fs::remove_file(scratch);
    assert_eq!(&bytes[..4], b"fLaC", "{}", media.display());
    assert_eq!(bytes[4] & 0x7F, 0, "STREAMINFO comes first");
    let info = &bytes[8..42];
    let packed = u64::from_be_bytes(info[10..18].try_into().unwrap());
    let md5 = info[18..34].iter().map(|b| format!("{b:02x}")).collect();
    (packed & 0xF_FFFF_FFFF, md5)
}

/// The MD5 of `media`'s decoded samples, packed as FLAC's MD5 hashes them.
fn pcm_md5(ffmpeg: &Path, media: &Path, codec: &str) -> String {
    let out = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(media)
        .args([
            "-map", "0:a:0", "-c:a", codec, "-f", "hash", "-hash", "md5", "-",
        ])
        .output()
        .expect("run ffmpeg md5");
    assert!(out.status.success() && out.stderr.is_empty());
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .strip_prefix("MD5=")
        .expect("MD5= line")
        .to_owned()
}

/// Two clips of one audio-only format, merged into `out_ext`.
struct AudioMergeCase {
    name: &'static str,
    clip_ext: &'static str,
    codec: &'static [&'static str],
    out_ext: &'static str,
    /// The PCM layout that carries every decoded bit, as FLAC's MD5 packs it.
    pcm: &'static str,
    /// Samples in one frame of a lossy codec; 0 for lossless audio, which must merge bit for bit.
    frame: u32,
}

impl AudioMergeCase {
    fn bytes_per_sample(&self) -> usize {
        match self.pcm {
            "s24le" => 3,
            "s32le" => 4,
            _ => 2,
        }
    }
}

const FLAC24: &[&str] = &[
    "-c:a",
    "flac",
    "-sample_fmt",
    "s32",
    "-bits_per_raw_sample",
    "24",
];

const AUDIO_MERGE_CASES: &[AudioMergeCase] = &[
    AudioMergeCase {
        name: "flac16",
        clip_ext: "flac",
        codec: &["-c:a", "flac"],
        out_ext: "flac",
        pcm: "s16le",
        frame: 0,
    },
    AudioMergeCase {
        name: "flac24",
        clip_ext: "flac",
        codec: FLAC24,
        out_ext: "flac",
        pcm: "s24le",
        frame: 0,
    },
    AudioMergeCase {
        name: "flac-mka",
        clip_ext: "flac",
        codec: &["-c:a", "flac"],
        out_ext: "mka",
        pcm: "s16le",
        frame: 0,
    },
    AudioMergeCase {
        name: "flac24-mp4",
        clip_ext: "flac",
        codec: FLAC24,
        out_ext: "mp4",
        pcm: "s24le",
        frame: 0,
    },
    AudioMergeCase {
        name: "wav",
        clip_ext: "wav",
        codec: &["-c:a", "pcm_s16le"],
        out_ext: "wav",
        pcm: "s16le",
        frame: 0,
    },
    AudioMergeCase {
        name: "mp3",
        clip_ext: "mp3",
        codec: &["-c:a", "libmp3lame", "-b:a", "192k"],
        out_ext: "mp3",
        pcm: "s16le",
        frame: 1152,
    },
    AudioMergeCase {
        name: "opus",
        clip_ext: "opus",
        codec: &["-c:a", "libopus", "-b:a", "128k"],
        out_ext: "opus",
        pcm: "s16le",
        frame: 960,
    },
    AudioMergeCase {
        name: "m4a",
        clip_ext: "m4a",
        codec: &["-c:a", "aac", "-b:a", "192k"],
        out_ext: "m4a",
        pcm: "s16le",
        frame: 1024,
    },
    AudioMergeCase {
        name: "m4a-mka",
        clip_ext: "m4a",
        codec: &["-c:a", "aac", "-b:a", "192k"],
        out_ext: "mka",
        pcm: "s16le",
        frame: 1024,
    },
];

/// Merging two 3 s clips of each audio-only format keeps every sample and reports the merged
/// length as each clip reports its own. Lossless audio merges bit for bit, and a FLAC header
/// counts and hashes all of it. A lossy codec plays at most one frame of the first clip's padding
/// and the second clip's priming at the join, as copying its frames must, and the container counts
/// that frame too, so no player cuts the end.
#[test]
fn golden_concat_audio_only_formats_keep_every_sample_and_their_reported_length() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("concat_audio_only");
    let cancel = AtomicBool::new(false);
    for case in AUDIO_MERGE_CASES {
        let clip = dir.join(format!("{}-clip.{}", case.name, case.clip_ext));
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-ac",
            "2",
        ];
        args.extend_from_slice(case.codec);
        args.push(clip.to_str().unwrap());
        run_ffmpeg(&ffmpeg, &args);
        let merged = dir.join(format!("{}-merged.{}", case.name, case.out_ext));
        let joins = concat_files_to_path(
            &[clip.clone(), clip.clone()],
            ConcatOptions::default(),
            &merged,
            &cancel,
            |_| {},
        )
        .unwrap_or_else(|e| panic!("{}: concat: {e}", case.name));

        let sample = 1.0 / 48_000.0;
        let seconds = |pcm: &[u8]| (pcm.len() / (2 * case.bytes_per_sample())) as f64 * sample;
        let clip_pcm = decode_pcm(&ffmpeg, &clip, case.pcm);
        let merged_pcm = decode_pcm(&ffmpeg, &merged, case.pcm);
        let (clip_sec, decoded_sec) = (seconds(&clip_pcm), seconds(&merged_pcm));
        let container_sec = ffprobe_format_key_f64(&ffprobe, &merged, "duration");
        let stream_sec = ffprobe_strings(&ffprobe, &merged, "a:0", "stream", "duration")
            .first()
            .and_then(|v| v.parse::<f64>().ok());
        let (code, stderr) = strict_decode(&ffmpeg, &merged);
        eprintln!(
            "[audio merge] {}: clip {clip_sec:.6}s, joins {joins:?}, container {container_sec:.6}s, \
             stream {stream_sec:?}, decoded {decoded_sec:.6}s, -xerror exit {code:?} with {} lines",
            case.name,
            stderr.len()
        );
        assert!(
            code == Some(0) && stderr.is_empty(),
            "{}: {stderr:?}",
            case.name
        );

        if case.frame == 0 {
            assert!(
                merged_pcm == [clip_pcm.as_slice(), clip_pcm.as_slice()].concat(),
                "{}: the merge decodes to the two clips back to back",
                case.name
            );
            assert!(
                (container_sec - decoded_sec).abs() < 1e-6
                    && stream_sec.is_none_or(|s| (s - decoded_sec).abs() < 1e-6),
                "{}: container {container_sec}s, stream {stream_sec:?}, decoded {decoded_sec}s",
                case.name
            );
            assert!(
                (joins[0] - clip_sec).abs() < 1e-6,
                "{}: join {joins:?}",
                case.name
            );
            if case.codec[1] == "flac" {
                let codec = if case.pcm == "s24le" {
                    "pcm_s24le"
                } else {
                    "pcm_s16le"
                };
                let scratch = dir.join(format!("{}-streaminfo.flac", case.name));
                let (total, md5) = flac_streaminfo(&ffmpeg, &merged, &scratch);
                assert_eq!(
                    total as usize,
                    merged_pcm.len() / (2 * case.bytes_per_sample()),
                    "{}: STREAMINFO total samples",
                    case.name
                );
                assert_eq!(
                    md5,
                    pcm_md5(&ffmpeg, &merged, codec),
                    "{}: STREAMINFO MD5",
                    case.name
                );
            }
        } else {
            let frame = f64::from(case.frame) * sample;
            let residue = decoded_sec - 2.0 * clip_sec;
            assert!(
                residue.abs() <= frame + 1e-9,
                "{}: the join plays {residue:.6}s beyond the two clips",
                case.name
            );
            // Matroska marks padding that a frame decodes but no clip holds as discard padding,
            // so it reports exactly what plays, to its millisecond timestamps. Its duration counts
            // from its first timestamp, a codec delay before zero, and what plays runs from the
            // start time: zero where FFmpeg skips the priming, the delay before it where FFmpeg
            // plays it. Any other container reports what plays as FFmpeg's own copy of one clip
            // into it does.
            let (offset, expected, precision) = if case.out_ext == "mka" {
                let probed = |section: &str, key: &str| {
                    ffprobe_strings(&ffprobe, &merged, "a:0", section, key)
                        .first()
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(0.0)
                };
                let delay_sec = probed("stream", "initial_padding") * sample;
                let played_sec = container_sec - delay_sec - probed("format", "start_time");
                eprintln!(
                    "[audio merge] {}: codec delay {delay_sec:.6}s, {played_sec:.6}s reported to play",
                    case.name
                );
                (played_sec - decoded_sec, 0.0, 1e-3)
            } else {
                let reference = dir.join(format!("{}-reference.{}", case.name, case.out_ext));
                run_ffmpeg(
                    &ffmpeg,
                    &[
                        "-i",
                        clip.to_str().unwrap(),
                        "-c",
                        "copy",
                        reference.to_str().unwrap(),
                    ],
                );
                let played = seconds(&decode_pcm(&ffmpeg, &reference, case.pcm));
                let reported = ffprobe_format_key_f64(&ffprobe, &reference, "duration");
                eprintln!(
                    "[audio merge] {}: one clip copied reports {reported:.6}s for {played:.6}s decoded",
                    case.name
                );
                (container_sec - decoded_sec, reported - played, sample)
            };
            assert!(
                (offset - expected).abs() < 1.5 * precision,
                "{}: the merge reports {container_sec:.6}s for {decoded_sec:.6}s decoded, {:.6}s \
                 off where {expected:.6}s is expected",
                case.name,
                offset
            );
            assert!(
                stream_sec.is_none_or(|s| (s - container_sec).abs() < 1e-6),
                "{}: stream {stream_sec:?}, container {container_sec}",
                case.name
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_concat_that_fails_leaves_no_file_and_spares_a_destination_it_cannot_open() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("concat_failure_residue");
    let h264 = dir.join("h264-aac.mp4");
    run_ffmpeg(
        &ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            h264.to_str().unwrap(),
        ],
    );
    let flac = |name: &str, codec: &[&str]| {
        let path = dir.join(name);
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-ac",
            "2",
        ];
        args.extend_from_slice(codec);
        args.push(path.to_str().unwrap());
        run_ffmpeg(&ffmpeg, &args);
        path
    };
    let flac16 = flac("16bit.flac", &["-c:a", "flac"]);
    let flac24 = flac("24bit.flac", FLAC24);
    let (h264_flac16, h264_flac24) = (
        h264_flac_clip(&ffmpeg, &dir, 16),
        h264_flac_clip(&ffmpeg, &dir, 24),
    );
    // Two folders of 120 characters put every destination past 295 UTF-16 units.
    let long_dir = dir.join("l".repeat(120)).join("p".repeat(120));
    std::fs::create_dir_all(&long_dir).unwrap();
    let units = |path: &Path| path.to_str().unwrap().encode_utf16().count();

    let idle = AtomicBool::new(false);
    let cancelled = AtomicBool::new(true);
    let cases: [(&str, [&PathBuf; 2], &AtomicBool, &str); 5] = [
        // FFmpeg's WebM writer refuses H.264 and AAC only once the file exists.
        (
            "refused.webm",
            [&h264, &h264],
            &idle,
            "concat avformat_write_header",
        ),
        (
            "cancelled.mp4",
            [&h264, &h264],
            &cancelled,
            "media operation cancelled",
        ),
        (
            "cancelled.flac",
            [&flac16, &flac16],
            &cancelled,
            "media operation cancelled",
        ),
        (
            "mixed-depth.flac",
            [&flac16, &flac24],
            &idle,
            "clip 2 audio track 1 is 24-bit, but clip 1's is 16-bit",
        ),
        (
            "mixed-depth.mkv",
            [&h264_flac16, &h264_flac24],
            &idle,
            "clip 2 audio track 1 is 24-bit, but clip 1's is 16-bit",
        ),
    ];
    for folder in [&dir, &long_dir] {
        for (name, [first, second], cancel, expected) in cases {
            let out = folder.join(format!("failed-merge-{name}"));
            let err = concat_files_to_path(
                &[first.clone(), second.clone()],
                ConcatOptions::default(),
                &out,
                cancel,
                |_| {},
            )
            .expect_err(name)
            .to_string();
            assert!(err.contains(expected), "{name}: {err}");
            assert!(
                !out.exists(),
                "{name} at {} UTF-16 units left {:?}",
                units(&out),
                std::fs::metadata(&out)
            );
        }
    }
    assert!(units(&long_dir.join("failed-merge-cancelled.mp4")) >= 295);

    for folder in [&dir, &long_dir] {
        let protected = folder.join("protected.mp4");
        std::fs::write(&protected, b"keep me").unwrap();
        let mut permissions = std::fs::metadata(&protected).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&protected, permissions.clone()).unwrap();
        concat_files_to_path(
            &[h264.clone(), h264.clone()],
            ConcatOptions::default(),
            &protected,
            &idle,
            |_| {},
        )
        .expect_err("a read-only destination cannot be opened");
        assert_eq!(
            std::fs::read(&protected).unwrap(),
            b"keep me",
            "{} UTF-16 units",
            units(&protected)
        );
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&protected, permissions).unwrap();
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// A 2 s H.264 clip at 25 fps with mono 48 kHz FLAC of `bits` bits, in MKV.
fn h264_flac_clip(ffmpeg: &Path, dir: &Path, bits: u32) -> PathBuf {
    let clip = dir.join(format!("h264-flac{bits}.mkv"));
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=25",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000",
        "-t",
        "2",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-ac",
        "1",
    ];
    args.extend_from_slice(if bits == 24 {
        FLAC24
    } else {
        &["-c:a", "flac"]
    });
    args.push(clip.to_str().unwrap());
    run_ffmpeg(ffmpeg, &args);
    clip
}

#[test]
fn golden_concat_refuses_flac_depths_that_differ_beside_h264_and_merges_matching_ones() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("concat_flac_depths");
    let clip16 = h264_flac_clip(&ffmpeg, &dir, 16);
    let clip24 = h264_flac_clip(&ffmpeg, &dir, 24);
    let cancel = AtomicBool::new(false);
    for (order, [a, b]) in [
        ([&clip16, &clip24], [16, 24]),
        ([&clip24, &clip16], [24, 16]),
    ] {
        let entries = order.map(|clip| merge_entry(clip));
        assert_eq!(
            entries
                .each_ref()
                .map(|e| e.audio_streams[0].bits_per_sample),
            [Some(a), Some(b)]
        );
        let mkv = dir.join("merged.mkv");
        for output in [None, Some(mkv.as_path())] {
            let compat = check_merge_compatibility(&entries, output);
            assert!(!compat.ready, "{a}+{b} into {output:?}");
            assert_eq!(
                compat.errors,
                [format!("Audio bit depths differ ({a}-bit vs {b}-bit).")]
            );
        }
        let out = dir.join(format!("direct-{a}-{b}.mkv"));
        let err = concat_files_to_path(
            &order.map(|clip| clip.clone()),
            ConcatOptions::default(),
            &out,
            &cancel,
            |_| {},
        )
        .expect_err("mixed depths")
        .to_string();
        assert!(
            err.contains(&format!(
                "clip 2 audio track 1 is {b}-bit, but clip 1's is {a}-bit"
            )),
            "{err}"
        );
        assert!(!out.exists(), "{a}+{b} left {:?}", std::fs::metadata(&out));

        // A cancel stops the check of the later clips before it refuses them.
        let err = concat_files_to_path(
            &order.map(|clip| clip.clone()),
            ConcatOptions::default(),
            &out,
            &AtomicBool::new(true),
            |_| {},
        )
        .expect_err("cancelled");
        assert!(matches!(err, MediaError::Cancelled), "{a}+{b}: {err}");
        assert!(!out.exists(), "{a}+{b} left {:?}", std::fs::metadata(&out));
    }

    let entries = [merge_entry(&clip16), merge_entry(&clip16)];
    assert!(check_merge_compatibility(&entries, None).ready);
    let merged = dir.join("matching.mkv");
    let joins = concat_files_to_path(
        &[clip16.clone(), clip16.clone()],
        ConcatOptions::default(),
        &merged,
        &cancel,
        |_| {},
    )
    .expect("matching depths merge");
    verify_staged_file(&merged, &joins).expect("verify the matching merge");
    assert_eq!(ffprobe_video_frame_count(&ffprobe, &merged), 100);
    assert_eq!(decode_pcm(&ffmpeg, &merged, "s16le").len() / 2, 192_000);
    let (code, stderr) = strict_decode(&ffmpeg, &merged);
    assert!(code == Some(0) && stderr.is_empty(), "{stderr:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_concat_cancel_stops_mid_prevalidation() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("concat_cancel_mid_check");
    let clip16 = h264_flac_clip(&ffmpeg, &dir, 16);
    let clip24 = h264_flac_clip(&ffmpeg, &dir, 24);
    let sources = [clip16.clone(), clip16.clone(), clip16, clip24];
    let out = dir.join("cancelled.mkv");
    let cancel = AtomicBool::new(false);
    let (started_tx, started_rx) = mpsc::channel();
    let (flipped_tx, flipped_rx) = mpsc::channel();
    let fractions = std::thread::scope(|s| {
        let cancel = &cancel;
        s.spawn(move || {
            if started_rx.recv().is_ok() {
                cancel.store(true, Ordering::Relaxed);
                let _ = flipped_tx.send(());
            }
        });
        let started_tx = started_tx;
        let mut fractions = Vec::new();
        let result = concat_files_to_path(&sources, ConcatOptions::default(), &out, cancel, |f| {
            if fractions.is_empty() {
                started_tx.send(()).expect("signal the cancel thread");
                flipped_rx.recv().expect("cancel flipped");
            }
            fractions.push(f);
        });
        drop(started_tx);
        let err = result.expect_err("a merge cancelled during its checks");
        assert!(matches!(err, MediaError::Cancelled), "{err}");
        fractions
    });
    // One report as clip 1's check starts, then the one that carries the cancel into clip 2's.
    assert_eq!(fractions, [0.0, 0.0]);
    assert!(!out.exists(), "left {:?}", std::fs::metadata(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A merged file whose picture decodes but whose sound stops (FLAC packets of the second clip's
/// depth under the first clip's header, as FFmpeg's concat demuxer copies them) fails
/// verification, in either order and whether or not the joins are probed.
#[test]
fn golden_verify_fails_an_output_whose_audio_stops_decoding() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("verify_broken_audio");
    let clip16 = h264_flac_clip(&ffmpeg, &dir, 16);
    let clip24 = h264_flac_clip(&ffmpeg, &dir, 24);
    for clip in [&clip16, &clip24] {
        verify_staged_file(clip, &[]).expect("a whole clip verifies");
    }
    for (name, order) in [("16-24", [&clip16, &clip24]), ("24-16", [&clip24, &clip16])] {
        let list = dir.join(format!("{name}.txt"));
        let lines: Vec<String> = order
            .iter()
            .map(|clip| format!("file '{}'", clip.to_str().unwrap().replace('\\', "/")))
            .collect();
        std::fs::write(&list, lines.join("\n")).unwrap();
        let broken = dir.join(format!("broken-{name}.mkv"));
        run_ffmpeg(
            &ffmpeg,
            &[
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
                list.to_str().unwrap(),
                "-c",
                "copy",
                broken.to_str().unwrap(),
            ],
        );
        let (code, _) = strict_decode(&ffmpeg, &broken);
        assert_ne!(code, Some(0), "{name}: FFmpeg itself fails to decode it");
        for joins in [&[][..], &[2.0][..]] {
            let err = verify_staged_file(&broken, joins)
                .expect_err(name)
                .to_string();
            assert!(
                err.contains("cold-seek decode of audio track 1 failed"),
                "{name} {joins:?}: {err}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `verify_staged_file` on a failing disk: while the verifier decodes the picture, or checks the
/// audio tracks when `in_audio_check` is set, every read of a packet at or past `fault_at_sec` into
/// the file fails with EIO, or only the first when `once` is set. Returns the verifier's refusal.
fn verify_with_read_fault(
    path: &Path,
    join_times_sec: &[f64],
    in_audio_check: bool,
    fault_at_sec: f64,
    once: bool,
) -> Result<(), String> {
    let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    let probes: Vec<f64> = if join_times_sec.is_empty() {
        Vec::new()
    } else {
        std::iter::once(0.0)
            .chain(join_times_sec.iter().copied())
            .collect()
    };
    let mut raw = shear_media_sys::ShearVerifyResult::default();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    // SAFETY: All pointers stay valid for the synchronous FFI call.
    let rc = unsafe {
        shear_media_sys::shear_test_verify_cold_seek_with_read_fault(
            c_path.as_ptr(),
            if probes.is_empty() {
                std::ptr::null()
            } else {
                probes.as_ptr()
            },
            probes.len(),
            i32::from(in_audio_check),
            fault_at_sec,
            i32::from(once),
            &mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc == shear_media_sys::SHEAR_OK {
        return Ok(());
    }
    // SAFETY: The verifier leaves a NUL-terminated message in `err_buf`.
    let message = unsafe { std::ffi::CStr::from_ptr(err_buf.as_ptr()) };
    Err(message.to_string_lossy().into_owned())
}

#[test]
fn golden_verify_fails_on_a_read_error_at_any_point_of_a_probe() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("verify_read_fault");
    let clip = h264_flac_clip(&ffmpeg, &dir, 16);
    let merged = dir.join("merged.mkv");
    let joins = concat_files_to_path(
        &[clip.clone(), clip],
        ConcatOptions::default(),
        &merged,
        &AtomicBool::new(false),
        |_| {},
    )
    .expect("two matching clips merge");
    assert_eq!(joins.len(), 1, "{joins:?}");
    assert!((joins[0] - 2.0).abs() < 0.05, "{joins:?}");

    // A disk that never fails here changes nothing.
    for probes in [&[][..], &joins[..]] {
        verify_staged_file(&merged, probes).expect("the merge verifies");
        for in_audio_check in [false, true] {
            verify_with_read_fault(&merged, probes, in_audio_check, 60.0, false)
                .expect("no read reaches the fault");
        }
    }

    let audio = "cold-seek decode of audio track 1 failed at 3.";
    let video = "cold-seek decode failed at 3.";
    let default_probes: &[f64] = &[];
    let cases = [
        (
            "audio, before the near-end probe's first packet",
            default_probes,
            true,
            2.0,
            false,
            audio,
        ),
        (
            "audio, after near-end frames decoded, joins probed",
            &joins,
            true,
            3.0,
            false,
            audio,
        ),
        (
            "audio, after near-end frames decoded, failing once",
            default_probes,
            true,
            3.0,
            true,
            audio,
        ),
        (
            "video, after the near-end keyframe was sent",
            default_probes,
            false,
            2.01,
            false,
            video,
        ),
        (
            "video, after the near-end keyframe was sent, failing once",
            default_probes,
            false,
            2.01,
            true,
            video,
        ),
    ];
    let outcomes: Vec<_> = cases
        .iter()
        .map(|&(name, probes, in_audio_check, at, once, refusal)| {
            let outcome = verify_with_read_fault(&merged, probes, in_audio_check, at, once);
            (name, refusal, outcome)
        })
        .collect();
    for (name, refusal, outcome) in &outcomes {
        let refused = outcome
            .as_ref()
            .is_err_and(|err| err.starts_with(refusal) && err.ends_with("(I/O error)"));
        assert!(refused, "{name}: {outcome:?}\nevery case: {outcomes:#?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 2 s MKV with two H.264 video tracks: a 320x240 `yuv420p` picture and a second one of
/// `second`'s size, pixel format and display rotation.
fn two_picture_mkv(ffmpeg: &Path, dir: &Path, name: &str, second: (&str, &str, &str)) -> PathBuf {
    let (size, pix_fmt, rotation) = second;
    let plain = dir.join(format!("{name}-plain.mkv"));
    run_ffmpeg(
        ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size={size}:rate=25"),
            "-t",
            "2",
            "-map",
            "0:v",
            "-map",
            "1:v",
            "-c:v",
            "libx264",
            "-pix_fmt:v:0",
            "yuv420p",
            "-pix_fmt:v:1",
            pix_fmt,
            plain.to_str().unwrap(),
        ],
    );
    // A stream copy carries a display matrix that an encode would apply to the pixels instead.
    let clip = dir.join(format!("{name}.mkv"));
    run_ffmpeg(
        ffmpeg,
        &[
            "-display_rotation:v:1",
            rotation,
            "-i",
            plain.to_str().unwrap(),
            "-map",
            "0",
            "-c",
            "copy",
            clip.to_str().unwrap(),
        ],
    );
    clip
}

#[test]
fn golden_concat_and_merge_check_agree_on_every_video_track() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("concat_second_picture");
    let base = two_picture_mkv(&ffmpeg, &dir, "base", ("160x96", "yuv420p", "0"));
    let entry = merge_entry(&base);
    assert_eq!(
        entry
            .video_streams
            .iter()
            .map(|v| (
                v.picture.width,
                v.picture.height,
                v.picture.pixel_format.as_deref()
            ))
            .collect::<Vec<_>>(),
        [(320, 240, Some("yuv420p")), (160, 96, Some("yuv420p"))]
    );
    let cancel = AtomicBool::new(false);
    let merge = |second: &Path, out: &Path| {
        concat_files_to_path(
            &[base.clone(), second.to_path_buf()],
            ConcatOptions::default(),
            out,
            &cancel,
            |_| {},
        )
    };

    let same = two_picture_mkv(&ffmpeg, &dir, "same", ("160x96", "yuv420p", "0"));
    assert!(check_merge_compatibility(&[entry.clone(), merge_entry(&same)], None).ready);
    let merged = dir.join("merged.mkv");
    let joins = merge(&same, &merged).expect("matching second tracks merge");
    verify_staged_file(&merged, &joins).expect("verify the merge");
    for track in ["v:0", "v:1"] {
        assert_eq!(
            ffprobe_strings(&ffprobe, &merged, track, "frame", "pts_time").len(),
            100,
            "{track}"
        );
    }

    for (name, second, refusal, c_refusal) in [
        (
            "smaller",
            ("128x96", "yuv420p", "0"),
            "Video track 2 resolutions differ (160x96 vs 128x96).",
            "clip 2 video track 2 is 128x96, but clip 1's is 160x96",
        ),
        (
            "yuv444p",
            ("160x96", "yuv444p", "0"),
            "Video track 2 pixel formats differ (yuv420p vs yuv444p).",
            "clip 2 video track 2 is yuv444p, but clip 1's is yuv420p",
        ),
        (
            "turned",
            ("160x96", "yuv420p", "90"),
            "Video track 2 rotations differ (0° vs 270°).",
            "clip 2 video track 2 turns 270 degrees, but clip 1's turns 0",
        ),
    ] {
        let other = two_picture_mkv(&ffmpeg, &dir, name, second);
        let compat = check_merge_compatibility(&[entry.clone(), merge_entry(&other)], None);
        assert!(!compat.ready, "{name}");
        assert_eq!(compat.errors, [refusal], "{name}");
        let out = dir.join(format!("refused-{name}.mkv"));
        match merge(&other, &out).expect_err(name) {
            MediaError::Ffi { code, message } => {
                assert_eq!(code, shear_media_sys::SHEAR_ERR_INVALID_ARG, "{name}");
                assert!(message.contains(c_refusal), "{name}: {message}");
            }
            err => panic!("{name}: {err}"),
        }
        assert!(!out.exists(), "{name} left {:?}", std::fs::metadata(&out));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_verify_passes_audio_tracks_that_end_before_the_video() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("verify_short_audio");
    let clip = |name: &str, tracks: &[(&str, &str)]| {
        let path = dir.join(name);
        let mut args: Vec<String> = ["-f", "lavfi", "-t", "10", "-i"].map(String::from).to_vec();
        args.push("testsrc2=size=320x240:rate=25".into());
        for (i, (secs, _)) in tracks.iter().enumerate() {
            let tone = format!("sine=frequency={}:sample_rate=48000", 440 * (i + 1));
            args.extend(["-f", "lavfi", "-t", secs, "-i", &tone].map(String::from));
        }
        args.extend(["-map", "0:v"].map(String::from));
        for (i, (_, codec)) in tracks.iter().enumerate() {
            args.extend([
                "-map".into(),
                format!("{}:a", i + 1),
                format!("-c:a:{i}"),
                (*codec).into(),
            ]);
        }
        args.extend(
            [
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "50",
                "-keyint_min",
                "50",
                "-sc_threshold",
                "0",
                "-ac",
                "1",
                path.to_str().unwrap(),
            ]
            .map(String::from),
        );
        run_ffmpeg(
            &ffmpeg,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        path
    };
    let clips = [
        clip("h264-aac7.mkv", &[("7", "aac")]),
        clip("h264-game-mic.mkv", &[("10", "aac"), ("7.5", "aac")]),
        clip("h264-flac7.mkv", &[("7", "flac")]),
    ];
    let cancel = AtomicBool::new(false);
    for clip in &clips {
        let name = clip.file_stem().unwrap().to_str().unwrap();
        verify_staged_file(clip, &[]).unwrap_or_else(|e| panic!("{name}: {e}"));

        let full = index_media_full(clip, &cancel).expect("index");
        let kf = full.index.keyframes();
        let seg = RequestedRange::new(kf[1], FrameIndex(full.index.frame_count())).unwrap();
        let out = dir.join(format!("{name}-cut.mkv"));
        let journal = dir.join(format!("{name}-journal.tsv"));
        run_transactional_cut(clip, &out, &journal, &[seg], false, false);

        let entries = [merge_entry(clip), merge_entry(clip)];
        let merged = dir.join(format!("{name}-merged.mkv"));
        let compat = check_merge_compatibility(&entries, Some(&merged));
        assert!(compat.ready, "{name}: {:?}", compat.errors);
        let joins = concat_files_to_path(
            &[clip.clone(), clip.clone()],
            ConcatOptions::default(),
            &merged,
            &cancel,
            |_| {},
        )
        .unwrap_or_else(|e| panic!("{name} merge: {e}"));
        verify_staged_file(&merged, &joins).unwrap_or_else(|e| panic!("{name} merged: {e}"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_merge_checks_every_audio_track_it_copies() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("merge_every_track");
    let vp9 = |name: &str, second_track: bool| {
        let clip = dir.join(name);
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000",
            "-t",
            "2",
            "-map",
            "0:v",
            "-map",
            "1:a",
        ];
        if second_track {
            args.extend_from_slice(&["-map", "2:a"]);
        }
        args.extend_from_slice(&[
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-g",
            "25",
            "-c:a:0",
            "libopus",
            "-c:a:1",
            "aac",
            clip.to_str().unwrap(),
        ]);
        run_ffmpeg(&ffmpeg, &args);
        clip
    };
    let both = vp9("vp9-opus-aac.mkv", true);
    let opus_only = vp9("vp9-opus.mkv", false);
    let entries = [merge_entry(&both), merge_entry(&both)];
    assert_eq!(entries[0].audio_streams.len(), 2);
    let cancel = AtomicBool::new(false);
    let merge = |sources: [&PathBuf; 2], out: &Path| {
        concat_files_to_path(
            &sources.map(|clip| clip.clone()),
            ConcatOptions::default(),
            out,
            &cancel,
            |_| {},
        )
    };

    let webm = dir.join("merged.webm");
    let compat = check_merge_compatibility(&entries, Some(&webm));
    assert!(!compat.ready);
    assert_eq!(
        compat.errors,
        ["WebM only supports Opus/Vorbis audio (found AAC)."]
    );
    assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
    merge([&both, &both], &webm).expect_err("WebM refuses AAC");
    assert!(!webm.exists(), "{:?}", std::fs::metadata(&webm));

    let mkv = dir.join("merged.mkv");
    assert!(check_merge_compatibility(&entries, Some(&mkv)).ready);
    let joins = merge([&both, &both], &mkv).expect("merge into MKV");
    verify_staged_file(&mkv, &joins).expect("verify the MKV merge");
    let codecs = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&mkv)
        .output()
        .expect("ffprobe codecs");
    assert_eq!(
        String::from_utf8_lossy(&codecs.stdout)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["vp9", "opus", "aac"]
    );

    for (order, [a, b]) in [([&both, &opus_only], [2, 1]), ([&opus_only, &both], [1, 2])] {
        let compat = check_merge_compatibility(&order.map(|clip| merge_entry(clip)), None);
        assert_eq!(
            compat.errors,
            [format!("Audio track counts differ ({a} vs {b}).")]
        );
        let out = dir.join(format!("tracks-{a}-{b}.mkv"));
        let err = merge(order, &out)
            .expect_err("track counts differ")
            .to_string();
        let noun = if b == 1 { "track" } else { "tracks" };
        assert!(
            err.contains(&format!("clip 2 has {b} audio {noun}, but clip 1 has {a}")),
            "{err}"
        );
        assert!(!out.exists(), "{:?}", std::fs::metadata(&out));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_probe_encoders_detects_live_mf_capabilities() {
    if !ensure_media_runtime() {
        return;
    }
    let caps = probe_available_encoders();
    eprintln!(
        "[golden_probe] h264_mf={} hevc_mf={} av1_mf={}",
        caps.h264_mf, caps.hevc_mf, caps.av1_mf
    );
    #[cfg(windows)]
    assert!(
        caps.h264_mf,
        "expected h264_mf hardware/MFT encoder to be available on Windows"
    );
}

#[test]
fn golden_transcode_frame_accurate_mid_gop_cut() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let t0 = full.index.boundary_pts(FrameIndex(0)).to_seconds();

    let find_non_kf_near = |target_offset_sec: f64| -> FrameIndex {
        let mut best = FrameIndex(1);
        let mut best_dist = f64::INFINITY;
        for (i, frame) in full.index.frames().iter().enumerate() {
            if frame.is_keyframe {
                continue;
            }
            let rel = frame.pts.to_seconds() - t0;
            let dist = (rel - target_offset_sec).abs();
            if dist < best_dist {
                best_dist = dist;
                best = FrameIndex(i);
            }
        }
        best
    };

    let start_f = find_non_kf_near(1.3);
    let end_f = find_non_kf_near(3.8);
    assert!(!full.index.frame(start_f).unwrap().is_keyframe);
    assert!(!full.index.frame(end_f).unwrap().is_keyframe);
    let req = RequestedRange::new(start_f, end_f).expect("valid mid-GOP range");
    let expected_sec = (full.index.boundary_pts(end_f).to_seconds()
        - full.index.boundary_pts(start_f).to_seconds())
    .max(0.0);
    assert!(
        (expected_sec - 2.5).abs() < 0.3,
        "expected ~2.5s mid-GOP slice, got {expected_sec:.3}s"
    );

    let src_audio_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.codec_name.as_str());
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let caps = probe_available_encoders();
    let plan = plan_transcode(
        TranscodeConfig {
            codec: VideoCodecChoice::H264,
            quality: QualityLevel::Balanced,
            size_limit_mb: None,
            max_resolution: ResolutionCap::P1080,
            max_fps: FrameRateCap::Fps60,
            audio: TranscodeAudioMode::AutoPassthru,
        },
        expected_sec,
        full.video_width,
        full.video_height,
        src_audio_codec.is_some(),
        src_audio_codec,
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan mid-GOP transcode");

    let dir = temp_test_dir("transcode_mid_gop");
    let out = dir.join("mid-gop-cut.mp4");
    let mut last_prog = 0.0;
    let joins = export_transcode_to_path(
        &full.index,
        &clip,
        &[req],
        &enabled,
        TranscodeExportOptions {
            plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &out,
        &cancel,
        |p| {
            if p.fraction > last_prog {
                last_prog = p.fraction;
            }
        },
    )
    .expect("export frame-accurate mid-GOP cut");
    assert!(
        last_prog >= 0.99,
        "expected completion progress, got {last_prog}"
    );

    let report = verify_staged_file(&out, &joins).expect("verify mid-GOP transcoded MP4");
    assert!(report.decoded_probe_frames >= 2);
    let actual_sec = report.duration_us as f64 / 1_000_000.0;
    assert!(
        (actual_sec - expected_sec).abs() <= 0.20,
        "mid-GOP cut duration {actual_sec:.3}s drifted beyond +-0.20s of requested {expected_sec:.3}s"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_discord_20mb_and_50mb_respect_ceiling() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let src_audio_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.codec_name.as_str());
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap();
    let orig_sec = (full.index.boundary_pts(req.end()).to_seconds()
        - full.index.boundary_pts(req.start()).to_seconds())
    .max(0.0);
    let caps = probe_available_encoders();
    let dir = temp_test_dir("transcode_discord_ceilings");

    for (limit_mb, ceiling_bytes, name) in [
        (20u32, 20_000_000u64, "size-20mb.mp4"),
        (50u32, 50_000_000u64, "size-50mb.mp4"),
    ] {
        let plan = plan_transcode(
            TranscodeConfig {
                codec: VideoCodecChoice::H264,
                size_limit_mb: NonZeroU32::new(limit_mb),
                max_resolution: ResolutionCap::P1080,
                max_fps: FrameRateCap::Fps60,
                audio: TranscodeAudioMode::Aac,
                ..Default::default()
            },
            orig_sec,
            full.video_width,
            full.video_height,
            src_audio_codec.is_some(),
            src_audio_codec,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan size-capped transcode");

        let out = dir.join(name);
        let mut last_prog = 0.0;
        let joins = export_transcode_to_path(
            &full.index,
            &clip,
            &[req],
            &enabled,
            TranscodeExportOptions {
                plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &out,
            &cancel,
            |p| {
                if p.fraction > last_prog {
                    last_prog = p.fraction;
                }
            },
        )
        .expect("export Discord transcode");
        assert!(last_prog >= 0.99);

        let file_size = std::fs::metadata(&out).expect("stat Discord MP4").len();
        assert!(
            file_size > 0 && file_size <= ceiling_bytes,
            "{name} size {file_size} exceeded ceiling {ceiling_bytes}"
        );

        let report = verify_staged_file(&out, &joins).expect("verify Discord MP4");
        assert!(report.decoded_probe_frames >= 2);

        let reindexed = index_media_fast(&out, &cancel).expect("reindex Discord MP4");
        let v_stream = reindexed
            .index
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .expect("output video stream");
        if caps.h264_mf {
            assert_eq!(v_stream.codec_name, "h264", "{name} expected h264 video");
        }
        assert!(
            reindexed.video_width >= 2 && reindexed.video_width.is_multiple_of(2),
            "{name} requires even width"
        );
        assert!(
            reindexed.video_height >= 2 && reindexed.video_height.is_multiple_of(2),
            "{name} requires even height"
        );
        if src_audio_codec.is_some() {
            let a_stream = reindexed
                .index
                .streams
                .iter()
                .find(|s| s.kind == StreamKind::Audio)
                .expect("Discord MP4 must preserve audio");
            assert_eq!(a_stream.codec_name, "aac", "{name} expected aac audio");
        }
    }

    let mut retry_plan = plan_transcode(
        TranscodeConfig {
            size_limit_mb: NonZeroU32::new(20),
            audio: TranscodeAudioMode::Aac,
            ..Default::default()
        },
        orig_sec,
        full.video_width,
        full.video_height,
        src_audio_codec.is_some(),
        src_audio_codec,
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan retry base");
    let tight_ceiling = 2_000_000u64;
    retry_plan.rate_control = ResolvedRateControl::TargetBitrate {
        video_kbps: 3_000,
        max_video_kbps: 3_750,
        target_max_bytes: tight_ceiling,
    };
    let retry_out = dir.join("retry-ceiling.mp4");
    let mut saw_retry_stage = false;
    let retry_joins = export_transcode_to_path(
        &full.index,
        &clip,
        &[req],
        &enabled,
        TranscodeExportOptions {
            plan: retry_plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &retry_out,
        &cancel,
        |p| {
            if p.retrying_size {
                saw_retry_stage = true;
            }
        },
    )
    .expect("export retry-enforced ceiling");
    assert!(
        saw_retry_stage,
        "expected retrying_size progress flag proving ceiling retry pass ran"
    );
    let retry_size = std::fs::metadata(&retry_out).expect("stat retry MP4").len();
    assert!(
        retry_size > 0 && retry_size <= tight_ceiling,
        "retry output {retry_size} bytes exceeded tight ceiling {tight_ceiling}"
    );
    let retry_report = verify_staged_file(&retry_out, &retry_joins).expect("verify retry MP4");
    assert!(retry_report.decoded_probe_frames >= 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_quality_720p_with_audio_passthru() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let src_audio_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.codec_name.as_str());
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap();
    let orig_sec = (full.index.boundary_pts(req.end()).to_seconds()
        - full.index.boundary_pts(req.start()).to_seconds())
    .max(0.0);
    let caps = probe_available_encoders();

    let plan = plan_transcode(
        TranscodeConfig {
            codec: VideoCodecChoice::H264,
            quality: QualityLevel::Balanced,
            size_limit_mb: None,
            max_resolution: ResolutionCap::P720,
            max_fps: FrameRateCap::Fps30,
            audio: TranscodeAudioMode::AutoPassthru,
        },
        orig_sec,
        full.video_width,
        full.video_height,
        src_audio_codec.is_some(),
        src_audio_codec,
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan 720p transcode");
    if src_audio_codec.is_some() {
        assert_eq!(
            plan.audio,
            ResolvedAudioPlan::Passthru,
            "Web720p on AAC source at 1x must select Passthru audio"
        );
    }

    let dir = temp_test_dir("transcode_720p_passthru");
    let out = dir.join("web-720p.mp4");
    let joins = export_transcode_to_path(
        &full.index,
        &clip,
        &[req],
        &enabled,
        TranscodeExportOptions {
            plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &out,
        &cancel,
        |_| {},
    )
    .expect("export Web720p with passthru audio");

    let report = verify_staged_file(&out, &joins).expect("verify Web720p MP4");
    assert!(report.decoded_probe_frames >= 2);
    let actual_sec = report.duration_us as f64 / 1_000_000.0;
    assert!(
        (actual_sec - orig_sec).abs() < 0.5,
        "Web720p duration {actual_sec:.3}s drifted from source {orig_sec:.3}s"
    );

    let reindexed = index_media_fast(&out, &cancel).expect("reindex Web720p MP4");
    assert!(
        reindexed.video_height >= 2
            && reindexed.video_height <= 720
            && reindexed.video_height.is_multiple_of(2),
        "expected even height <= 720, got {}",
        reindexed.video_height
    );
    if src_audio_codec.is_some() {
        let a_stream = reindexed
            .index
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Audio)
            .expect("Web720p must retain passthru audio stream");
        assert_eq!(a_stream.codec_name, "aac");
    }

    let n = full.index.frame_count();
    assert!(
        n >= 120,
        "test_vfr_h264.mp4 must have >= 120 frames for 2-segment passthru stitch check, got {n}"
    );
    let seg_a = RequestedRange::new(FrameIndex(10), FrameIndex(55)).unwrap();
    let seg_b = RequestedRange::new(FrameIndex(75), FrameIndex(115)).unwrap();
    let expected_stitched = (full.index.boundary_pts(seg_a.end()).to_seconds()
        - full.index.boundary_pts(seg_a.start()).to_seconds())
        + (full.index.boundary_pts(seg_b.end()).to_seconds()
            - full.index.boundary_pts(seg_b.start()).to_seconds());
    let stitched_out = dir.join("web-720p-stitched.mp4");
    let stitched_joins = export_transcode_to_path(
        &full.index,
        &clip,
        &[seg_a, seg_b],
        &enabled,
        TranscodeExportOptions {
            plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &stitched_out,
        &cancel,
        |_| {},
    )
    .expect("export 2-segment passthru stitch");
    assert_eq!(stitched_joins.len(), 1);
    let stitched_report =
        verify_staged_file(&stitched_out, &stitched_joins).expect("verify stitched passthru");
    assert!(stitched_report.decoded_probe_frames >= 2);
    let stitched_sec = stitched_report.duration_us as f64 / 1_000_000.0;
    assert!(
        (stitched_sec - expected_stitched).abs() <= 0.30,
        "stitched duration {stitched_sec:.3}s drifted from expected {expected_stitched:.3}s"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_hevc_and_av1_when_gpu_supported() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let caps = probe_available_encoders();
    if !caps.hevc_mf && !caps.av1_mf {
        eprintln!("[golden_hevc_av1] skipping: neither hevc_mf nor av1_mf supported on this GPU");
        return;
    }

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let kf = full.index.keyframes();
    let end_f = if kf.len() >= 2 {
        kf[1]
    } else {
        FrameIndex(full.index.frame_count())
    };
    let req = RequestedRange::new(FrameIndex(0), end_f).unwrap();
    let slice_sec = (full.index.boundary_pts(req.end()).to_seconds()
        - full.index.boundary_pts(req.start()).to_seconds())
    .max(0.0);
    let src_audio_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.codec_name.as_str());
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let dir = temp_test_dir("transcode_hevc_av1");

    if caps.hevc_mf {
        let plan = plan_transcode(
            TranscodeConfig {
                codec: VideoCodecChoice::Hevc,
                quality: QualityLevel::Balanced,
                ..Default::default()
            },
            slice_sec,
            full.video_width,
            full.video_height,
            src_audio_codec.is_some(),
            src_audio_codec,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan HEVC");
        let out = dir.join("compact-hevc.mp4");
        let joins = export_transcode_to_path(
            &full.index,
            &clip,
            &[req],
            &enabled,
            TranscodeExportOptions {
                plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &out,
            &cancel,
            |_| {},
        )
        .expect("export CompactHevc");
        let report = verify_staged_file(&out, &joins).expect("verify CompactHevc MP4");
        assert!(report.decoded_probe_frames >= 2);
        let reindexed = index_media_fast(&out, &cancel).expect("reindex CompactHevc MP4");
        let v_stream = reindexed
            .index
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .expect("HEVC video stream");
        assert_eq!(v_stream.codec_name, "hevc");
        if let Some(ffprobe) = ffprobe_cli() {
            let probe = run_ffprobe_json(&ffprobe, &out);
            assert!(
                probe.contains("\"codec_tag_string\": \"hvc1\""),
                "expected hvc1 tag on HEVC MP4:\n{probe}"
            );
        }
        assert_bt709_in_container_and_bitstream(&out);
    }

    if caps.av1_mf {
        let plan = plan_transcode(
            TranscodeConfig {
                codec: VideoCodecChoice::Av1,
                quality: QualityLevel::Balanced,
                ..Default::default()
            },
            slice_sec,
            full.video_width,
            full.video_height,
            src_audio_codec.is_some(),
            src_audio_codec,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan AV1");
        let out = dir.join("compact-av1.mp4");
        let joins = export_transcode_to_path(
            &full.index,
            &clip,
            &[req],
            &enabled,
            TranscodeExportOptions {
                plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &out,
            &cancel,
            |_| {},
        )
        .expect("export CompactAv1");
        let report = verify_staged_file(&out, &joins).expect("verify CompactAv1 MP4");
        assert!(report.decoded_probe_frames >= 2);
        let reindexed = index_media_fast(&out, &cancel).expect("reindex CompactAv1 MP4");
        let v_stream = reindexed
            .index
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .expect("AV1 video stream");
        assert_eq!(v_stream.codec_name, "av1");
        assert_bt709_in_container_and_bitstream(&out);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_speed_2x_mp4() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_vfr_h264_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index VFR MP4");
    let kf = full.index.keyframes();
    assert!(kf.len() >= 2, "expected at least 2 keyframes in fixture");
    let end_frame = if kf.len() >= 3
        && (full.index.boundary_pts(kf[2]).to_seconds()
            - full.index.boundary_pts(kf[0]).to_seconds())
            <= 4.5
    {
        kf[2]
    } else {
        kf[1]
    };
    let req = RequestedRange::new(kf[0], end_frame).unwrap();
    let slice_sec = (full.index.boundary_pts(req.end()).to_seconds()
        - full.index.boundary_pts(req.start()).to_seconds())
    .max(0.0);
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let caps = probe_available_encoders();
    let cfg = TranscodeConfig {
        quality: QualityLevel::Balanced,
        ..Default::default()
    };

    let plan_1x = plan_transcode(
        cfg,
        slice_sec,
        full.video_width,
        full.video_height,
        true,
        Some("aac"),
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan 1x MP4");
    let plan_2x = plan_transcode(
        cfg,
        slice_sec / 2.0,
        full.video_width,
        full.video_height,
        true,
        Some("aac"),
        ExportSpeed::Double,
        caps,
    )
    .expect("plan 2x MP4");

    let dir = temp_test_dir("transcode_mp4_speed");
    let mp4_1x = dir.join("transcode-1x.mp4");
    let mp4_2x = dir.join("transcode-2x.mp4");

    let joins_1x = export_transcode_to_path(
        &full.index,
        &clip,
        &[req],
        &enabled,
        TranscodeExportOptions {
            plan: plan_1x,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &mp4_1x,
        &cancel,
        |_| {},
    )
    .expect("export 1x MP4");

    let joins_2x = export_transcode_to_path(
        &full.index,
        &clip,
        &[req],
        &enabled,
        TranscodeExportOptions {
            plan: plan_2x,
            speed: ExportSpeed::Double,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &mp4_2x,
        &cancel,
        |_| {},
    )
    .expect("export 2x MP4");

    for (path, plan, speed) in [
        (&mp4_1x, plan_1x, ExportSpeed::Normal),
        (&mp4_2x, plan_2x, ExportSpeed::Double),
    ] {
        let output = index_media_full(path, &cancel).expect("reindex CFR export");
        let fps = f64::from(plan.target_fps(&full.index, speed));
        let frames = output.index.frames();
        assert!(frames.len() > 1);
        for pair in frames.windows(2) {
            let interval = pair[1].pts.to_seconds() - pair[0].pts.to_seconds();
            assert!(
                (interval - 1.0 / fps).abs() < 0.0001,
                "{speed:?}: {interval}s at {fps} fps"
            );
        }
    }
    let rep_1x = verify_staged_file(&mp4_1x, &joins_1x).expect("verify 1x MP4");
    let rep_2x = verify_staged_file(&mp4_2x, &joins_2x).expect("verify 2x MP4");
    let dur_1x = rep_1x.duration_us as f64 / 1_000_000.0;
    let dur_2x = rep_2x.duration_us as f64 / 1_000_000.0;
    let ratio = dur_1x / dur_2x;
    assert!(
        (1.65..=2.35).contains(&ratio),
        "expected 2x MP4 duration ({dur_2x:.3}s) ~half of 1x ({dur_1x:.3}s), ratio={ratio:.2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_hdr10_tonemaps_to_sdr_bt709() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(clip) = ensure_hdr10_hevc_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index HDR10 HEVC MKV");
    assert!(full.is_hdr, "expected HDR10 fixture to be detected as HDR");

    let end_idx = FrameIndex(full.index.frame_count().min(60));
    let req = RequestedRange::new(FrameIndex(0), end_idx).unwrap();
    let slice_sec = (full.index.boundary_pts(req.end()).to_seconds()
        - full.index.boundary_pts(req.start()).to_seconds())
    .max(0.5);
    let src_audio_codec = full
        .index
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.codec_name.as_str());
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let caps = probe_available_encoders();
    let mut codecs = vec![VideoCodecChoice::H264];
    if caps.hevc_mf {
        codecs.push(VideoCodecChoice::Hevc);
    }
    if caps.av1_mf {
        codecs.push(VideoCodecChoice::Av1);
    }

    let dir = temp_test_dir("transcode_hdr10_sdr");
    for codec in codecs {
        let plan = plan_transcode(
            TranscodeConfig {
                codec,
                quality: QualityLevel::Balanced,
                max_resolution: ResolutionCap::P720,
                max_fps: FrameRateCap::Fps30,
                ..Default::default()
            },
            slice_sec,
            full.video_width,
            full.video_height,
            src_audio_codec.is_some(),
            src_audio_codec,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan HDR10 -> SDR 720p");

        let out = dir.join(format!("hdr10-tonemapped-sdr-{codec:?}.mp4"));
        let joins = export_transcode_to_path(
            &full.index,
            &clip,
            &[req],
            &enabled,
            TranscodeExportOptions {
                plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &out,
            &cancel,
            |_| {},
        )
        .expect("export HDR10 -> SDR transcode");

        let report = verify_staged_file(&out, &joins).expect("verify tonemapped SDR MP4");
        assert!(report.decoded_probe_frames >= 2);

        let reindexed = index_media_fast(&out, &cancel).expect("reindex tonemapped SDR MP4");
        assert!(
            !reindexed.is_hdr,
            "tonemapped {codec:?} output must be SDR, not HDR"
        );
        assert_bt709_in_container_and_bitstream(&out);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_rgb_matrix_source_drops_identity_matrix() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };

    let dir = temp_test_dir("transcode_rgb_matrix");
    let src = dir.join("srgb_gbr.mp4");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=2",
            "-c:v",
            "libx264rgb",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "rgb24",
            "-g",
            "30",
            "-bsf:v",
            "h264_metadata=colour_primaries=1:transfer_characteristics=13:matrix_coefficients=0:video_full_range_flag=1",
        ])
        .arg(&src)
        .status()
        .expect("run ffmpeg");
    if !status.success() {
        eprintln!("[golden_rgb_matrix] skipping: ffmpeg cannot encode libx264rgb");
        return;
    }

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&src, &cancel).expect("full index sRGB GBR MP4");
    let req = RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap();
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let caps = probe_available_encoders();
    let mut codecs = vec![VideoCodecChoice::H264];
    if caps.hevc_mf {
        codecs.push(VideoCodecChoice::Hevc);
    }
    if caps.av1_mf {
        codecs.push(VideoCodecChoice::Av1);
    }

    for codec in codecs {
        let plan = plan_transcode(
            TranscodeConfig {
                codec,
                quality: QualityLevel::Balanced,
                ..Default::default()
            },
            2.0,
            full.video_width,
            full.video_height,
            false,
            None,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan sRGB GBR transcode");
        let out = dir.join(format!("srgb-gbr-{codec:?}.mp4"));
        let joins = export_transcode_to_path(
            &full.index,
            &src,
            &[req],
            &enabled,
            TranscodeExportOptions {
                plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &out,
            &cancel,
            |_| {},
        )
        .expect("export sRGB GBR transcode");
        let report = verify_staged_file(&out, &joins).expect("verify sRGB GBR transcode");
        assert!(report.decoded_probe_frames >= 2);

        let probe = run_ffprobe_json(&ffprobe, &out);
        assert!(
            probe.contains("\"color_primaries\": \"bt709\"")
                && probe.contains("\"color_transfer\": \"iec61966-2-1\""),
            "expected the source primaries and transfer on the {codec:?} output:\n{probe}"
        );
        assert!(
            !probe.contains("\"color_space\": \"gbr\""),
            "4:2:0 {codec:?} output must not claim the RGB identity matrix:\n{probe}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

struct RgbFrame {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl RgbFrame {
    fn decode(ffmpeg: &Path, ffprobe: &Path, media: &Path, at_sec: f64) -> Self {
        let side = |key| ffprobe_numbers(ffprobe, media, "v:0", "stream", key)[0] as usize;
        let out = Command::new(ffmpeg)
            .args(["-v", "error", "-ss", &at_sec.to_string(), "-i"])
            .arg(media)
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .expect("run ffmpeg");
        let frame = Self {
            width: side("width"),
            height: side("height"),
            data: out.stdout,
        };
        assert_eq!(
            frame.data.len(),
            frame.width * frame.height * 3,
            "{} at {at_sec}s: {}",
            media.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        frame
    }

    fn colour(&self, x: usize, y: usize) -> &'static str {
        let at = (y * self.width + x) * 3;
        match [0, 1, 2].map(|channel| self.data[at + channel] > 128) {
            [true, false, false] => "red",
            [false, true, false] => "lime",
            [false, false, true] => "blue",
            [true, true, false] => "yellow",
            _ => "other",
        }
    }

    fn assert_quadrants(&self, split: (usize, usize), colours: [&str; 4], what: &str) {
        let around = |middle: usize, len: usize| [[4, middle - 6], [middle + 6, len - 5]];
        let (xs, ys) = (around(split.0, self.width), around(split.1, self.height));
        for (idx, colour) in colours.into_iter().enumerate() {
            for x in xs[idx % 2] {
                for y in ys[idx / 2] {
                    assert_eq!(self.colour(x, y), colour, "{what}: at {x},{y}");
                }
            }
        }
    }
}

fn quadrant_clip(ffmpeg: &Path, out: &Path, size: (u32, u32), args: &[&str]) {
    let (w, h) = (size.0 / 2, size.1 / 2);
    let tile = |colour: &str, name: &str| format!("color={colour}:size={w}x{h}:rate=30[{name}]");
    let graph = [
        tile("red", "a"),
        tile("lime", "b"),
        tile("blue", "c"),
        tile("yellow", "d"),
        "[a][b]hstack[t];[c][d]hstack[u];[t][u]vstack".to_owned(),
    ]
    .join(";");
    let mut all = vec!["-f", "lavfi", "-i", &graph, "-t", "1", "-c:v", "libx264"];
    all.extend(["-pix_fmt", "yuv420p", "-g", "15"]);
    all.extend(args);
    let out = out.to_str().unwrap();
    all.push(out);
    run_ffmpeg(ffmpeg, &all);
}

fn export_cropped(
    src: &Path,
    out: &Path,
    crop: CropRect,
    rotation_cw_deg: i32,
    config: TranscodeConfig,
) -> Result<(), MediaError> {
    let cancel = AtomicBool::new(false);
    let full = index_media_full(src, &cancel).expect("index the quadrant clip");
    let plan = plan_transcode(
        config,
        full.index.duration.to_seconds(),
        crop.width,
        crop.height,
        false,
        None,
        ExportSpeed::Normal,
        probe_available_encoders(),
    )
    .expect("plan the cropped transcode");
    let joins = export_transcode_to_path(
        &full.index,
        src,
        &[RequestedRange::new(FrameIndex(0), FrameIndex(full.index.frame_count())).unwrap()],
        &[full.index.primary_video_stream],
        TranscodeExportOptions {
            plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg,
            crop: Some(crop),
            strip_metadata: false,
        },
        out,
        &cancel,
        |_| {},
    )?;
    verify_staged_file(out, &joins).expect("verify the cropped transcode");
    Ok(())
}

const fn crop_rect(x: u32, y: u32, width: u32, height: u32) -> CropRect {
    CropRect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn golden_transcode_crop_keeps_the_box_after_rotation_and_before_the_resolution_cap() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("transcode_crop");
    let small = dir.join("small.mp4");
    quadrant_clip(&ffmpeg, &small, (640, 480), &[]);
    let large = dir.join("large.mp4");
    quadrant_clip(&ffmpeg, &large, (1280, 960), &[]);
    let out = dir.join("out.mp4");
    let check = |src: &Path, crop, rotation, max_resolution, size, split, colours, what: &str| {
        let config = TranscodeConfig {
            max_resolution,
            ..Default::default()
        };
        export_cropped(src, &out, crop, rotation, config).expect(what);
        let frame = RgbFrame::decode(&ffmpeg, &ffprobe, &out, 0.5);
        assert_eq!((frame.width, frame.height), size, "{what}");
        frame.assert_quadrants(split, colours, what);
    };

    check(
        &small,
        crop_rect(200, 60, 320, 240),
        0,
        ResolutionCap::Source,
        (320, 240),
        (120, 180),
        ["red", "lime", "blue", "yellow"],
        "crop",
    );
    check(
        &small,
        crop_rect(100, 200, 320, 300),
        90,
        ResolutionCap::Source,
        (320, 300),
        (140, 120),
        ["blue", "red", "yellow", "lime"],
        "crop and rotation",
    );
    check(
        &large,
        crop_rect(100, 200, 960, 720),
        0,
        ResolutionCap::P480,
        (640, 480),
        (360, 187),
        ["red", "lime", "blue", "yellow"],
        "crop and cap",
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_thin_crop_under_a_cap_stays_large_enough_for_every_encoder() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("transcode_thin_crop");
    let src = dir.join("quadrants.mp4");
    quadrant_clip(&ffmpeg, &src, (1280, 960), &[]);
    let out = dir.join("out.mp4");
    let encoders = probe_available_encoders();
    for codec in VideoCodecChoice::ALL {
        if !encoders.supports_codec(codec) {
            continue;
        }
        let config = TranscodeConfig {
            codec,
            max_resolution: ResolutionCap::P480,
            ..Default::default()
        };
        for (crop, size) in [
            (crop_rect(600, 0, 160, 960), (160, 960)),
            (crop_rect(560, 60, 200, 900), (160, 720)),
        ] {
            export_cropped(&src, &out, crop, 0, config).expect("export a thin crop");
            let frame = RgbFrame::decode(&ffmpeg, &ffprobe, &out, 0.5);
            assert_eq!((frame.width, frame.height), size, "{codec:?} {crop:?}");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_crop_follows_a_resolution_change_mid_stream() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        return;
    };
    let dir = temp_test_dir("transcode_crop_resize");
    let mut joined = Vec::new();
    for (size, offset) in [((640, 480), "1"), ((1280, 960), "2"), ((320, 240), "3")] {
        let part = dir.join("part.ts");
        let args = ["-f", "mpegts", "-output_ts_offset", offset];
        quadrant_clip(&ffmpeg, &part, size, &args);
        joined.extend(std::fs::read(&part).unwrap());
    }
    let src = dir.join("resizing.ts");
    std::fs::write(&src, joined).unwrap();
    let widths = ffprobe_numbers(&ffprobe, &src, "v:0", "frame", "width");
    assert_eq!(
        [widths[0], widths[45], widths[75]],
        [640.0, 1280.0, 320.0],
        "the source must change size twice"
    );

    let out = dir.join("out.mp4");
    let crop = crop_rect(200, 60, 320, 240);
    export_cropped(&src, &out, crop, 0, TranscodeConfig::default()).expect("export");
    for at_sec in [0.5, 1.5, 2.5] {
        let frame = RgbFrame::decode(&ffmpeg, &ffprobe, &out, at_sec);
        assert_eq!((frame.width, frame.height), (320, 240));
        frame.assert_quadrants(
            (120, 180),
            ["red", "lime", "blue", "yellow"],
            &format!("at {at_sec}s"),
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_transcode_refuses_a_crop_outside_the_turned_picture() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        return;
    };
    let dir = temp_test_dir("transcode_crop_range");
    let src = dir.join("quadrants.mp4");
    quadrant_clip(&ffmpeg, &src, (640, 480), &[]);
    let out = dir.join("out.mp4");
    let config = TranscodeConfig::default();
    for (crop, rotation) in [
        (crop_rect(322, 0, 320, 240), 0),
        (crop_rect(0, 242, 320, 240), 0),
        (crop_rect(u32::MAX, 0, 320, 240), 0),
        (crop_rect(0, 0, 640, 480), 90),
    ] {
        match export_cropped(&src, &out, crop, rotation, config) {
            Err(MediaError::Ffi { code, .. }) => {
                assert_eq!(code, shear_media_sys::SHEAR_ERR_INVALID_ARG, "{crop:?}");
            }
            other => panic!("{crop:?} turned {rotation}: {other:?}"),
        }
        assert!(!out.exists(), "{crop:?} left a file behind");
    }
    export_cropped(&src, &out, crop_rect(0, 0, 480, 640), 90, config).expect("exactly fits");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn golden_overwrite_open_file_after_releasing_worker_handles() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(fixture) = ensure_vfr_h264_fixture() else {
        return;
    };

    let dir = temp_test_dir("overwrite_open_file");
    let work_clip = dir.join("open_target.mp4");
    let journal = dir.join("journal.tsv");
    std::fs::copy(&fixture, &work_clip).expect("copy fixture to temp clip");

    let old_ts = SystemTime::now() - Duration::from_secs(90 * 86_400);
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(&work_clip)
        .expect("open temp clip for mtime stamp");
    f.set_modified(old_ts).expect("stamp 90-day-old mtime");
    drop(f);
    let expected_mtime = read_file_modified_time(&work_clip).expect("read stamped mtime");

    let (thumb_worker, thumb_rx) = ThumbWorker::spawn();
    let (mut indexer, index_rx) = IndexerActor::spawn();
    let (mut waveform_worker, _wave_rx) = WaveformWorker::spawn();

    thumb_worker.request_tiles(
        JobGen(1),
        work_clip.clone(),
        160,
        90,
        false,
        vec![
            (
                ThumbKey {
                    lod: 0,
                    tile_idx: 0,
                },
                0.5,
            ),
            (
                ThumbKey {
                    lod: 0,
                    tile_idx: 1,
                },
                2.0,
            ),
        ],
    );
    indexer.request_index(JobGen(1), work_clip.clone());
    waveform_worker.request_waveform(JobGen(1), work_clip.clone(), None, 128);

    let thumb_frame = thumb_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("ThumbWorker must decode at least one tile and hold open decoder");
    assert_eq!(thumb_frame.bgra.len(), 160 * 90 * 4);

    let full = {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = None;
        while Instant::now() < deadline {
            if let Ok(ev) = index_rx.recv_timeout(Duration::from_millis(100))
                && let IndexEvent::FullReady { media, .. } = ev
            {
                found = Some(media);
                break;
            }
        }
        found.expect("IndexerActor must finish full scan")
    };
    let orig_dur_sec = full.index.duration.to_seconds();
    let kf = full.index.keyframes();
    assert!(kf.len() >= 3, "expected at least 3 keyframes");

    let seg = RequestedRange::new(kf[0], kf[2]).unwrap();
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let policy = OutputPolicy::ReplaceExisting(work_clip.clone());
    let plan = build_export_plan(
        &full.index,
        work_clip.clone(),
        CutMode::KeyframeAligned,
        &[seg],
        false,
        enabled,
        policy.clone(),
    )
    .expect("build replace export plan");

    let mut stage = StageHandle::prepare(&work_clip, journal.clone()).expect("prepare stage");
    stage.set_preserve_modified(Some(expected_mtime));
    let cancel = AtomicBool::new(false);
    let joins = remux_plan_to_path(
        &full.index,
        &plan,
        RemuxOptions::default(),
        stage.part_path(),
        &cancel,
        |_| {},
    )
    .expect("remux while workers hold open file");
    stage.sync_to_disk().expect("sync staged part");
    let report = verify_staged_file(stage.part_path(), &joins).expect("verify staged part");
    assert!(report.decoded_probe_frames >= 2);

    indexer.request_index(JobGen(2), work_clip.clone());
    waveform_worker.request_waveform(JobGen(2), work_clip.clone(), None, 128);

    assert!(indexer.release_file_sync(Duration::from_secs(2)));
    assert!(waveform_worker.release_file_sync(Duration::from_secs(2)));
    assert!(thumb_worker.release_file_sync(Duration::from_secs(2)));

    let committed = stage
        .commit(&policy)
        .expect("atomic overwrite after releasing all worker handles");
    assert_eq!(committed, work_clip);

    let actual_mtime = std::fs::metadata(&work_clip)
        .expect("stat replaced clip")
        .modified()
        .expect("read replaced mtime");
    assert_eq!(actual_mtime, expected_mtime);

    let reindexed = index_media_fast(&work_clip, &cancel).expect("reindex replaced clip");
    let new_dur_sec = reindexed.index.duration.to_seconds();
    assert!(reindexed.index.frame_count() > 0);
    assert!(
        new_dur_sec < orig_dur_sec - 0.5,
        "expected shorter trimmed duration ({new_dur_sec:.3}s) than original ({orig_dur_sec:.3}s)"
    );
    assert!(read_journal(&journal).is_empty());
    assert!(reconcile_orphaned_parts(&journal).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

fn ffprobe_video_frame_count(ffprobe: &Path, media: &Path) -> u64 {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(media)
        .output()
        .expect("run ffprobe -count_frames");
    assert!(
        out.status.success(),
        "ffprobe -count_frames failed on {}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("ffprobe utf8");
    // MPEG-TS ffprobe prints one line under `programs` and one under `streams`; all must agree.
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_else(|| {
        panic!(
            "ffprobe returned empty nb_read_frames on {}",
            media.display()
        )
    });
    for extra in lines {
        assert_eq!(
            extra,
            first,
            "ffprobe returned conflicting nb_read_frames lines ({first:?} vs {extra:?}) on {}",
            media.display()
        );
    }
    first.parse::<u64>().unwrap_or_else(|e| {
        panic!(
            "failed parsing nb_read_frames={text:?} on {}: {e}",
            media.display()
        )
    })
}

fn ffprobe_video_codec_name(ffprobe: &Path, media: &Path) -> String {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(media)
        .output()
        .expect("run ffprobe codec_name");
    assert!(
        out.status.success(),
        "ffprobe codec_name failed on {}: {}",
        media.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("ffprobe utf8");
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_owned()
}

#[test]
fn regression_normalize_win_path_unc_and_dll_preflight() {
    assert_eq!(
        shear_media_sys::normalize_win_path(Path::new(r"\\?\UNC\fileserver\videos\clip.mp4")),
        PathBuf::from(r"\\fileserver\videos\clip.mp4")
    );
    assert_eq!(
        shear_media_sys::normalize_win_path(Path::new(r"\\fileserver\videos\clip.mp4")),
        PathBuf::from(r"\\fileserver\videos\clip.mp4")
    );
    assert_eq!(
        shear_media_sys::normalize_win_path(Path::new(r"\\?\C:\videos\clip.mp4")),
        PathBuf::from(r"C:\videos\clip.mp4")
    );

    let dir = temp_test_dir("dll_preflight");
    for &dll in shear_media_sys::REQUIRED_MEDIA_DLLS {
        if dll == "avformat-63.dll" || dll == "avcodec-63.dll" {
            continue;
        }
        std::fs::write(dir.join(dll), b"stub").expect("write placeholder dll");
    }
    let res = shear_media_sys::preflight_media_dlls(&dir);
    let _ = std::fs::remove_dir_all(&dir);

    if shear_media_sys::has_ffmpeg_sdk() {
        let err = res.expect_err("incomplete bin dir must fail preflight_media_dlls");
        assert!(
            err.contains("avformat-63.dll") && err.contains("avcodec-63.dll"),
            "expected missing DLL names in error, got: {err}"
        );
    } else {
        assert!(res.is_ok(), "stub build preflight must succeed: {res:?}");
    }
}

#[test]
fn regression_mpegts_bframes_remux_transcode_cold_seek_thumbs_and_zero_video_guard() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 requires ffmpeg/ffprobe"
        );
        return;
    };

    let dir = temp_test_dir("mpegts_bframes");
    let src_ts = dir.join("bframes.ts");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx264",
            "-g",
            "30",
            "-keyint_min",
            "30",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-f",
            "mpegts",
        ])
        .arg(&src_ts)
        .status()
        .expect("synthesize B-frame MPEG-TS");
    assert!(status.success(), "ffmpeg B-frame .ts synthesis failed");

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&src_ts, &cancel).expect("index B-frame .ts");
    let kf = full.index.keyframes();
    assert!(
        kf.len() >= 4,
        "expected >= 4 keyframes in 6s .ts, got {}",
        kf.len()
    );
    let enabled: Vec<_> = full
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let journal = dir.join("journal.tsv");

    let one_gop = RequestedRange::new(kf[1], kf[2]).unwrap();
    let out_ts_1gop = dir.join("cut_1gop.ts");
    let (_idx, rep_1gop, _warns) =
        run_transactional_cut(&src_ts, &out_ts_1gop, &journal, &[one_gop], true, false);
    assert!(rep_1gop.video_stream_index >= 0);
    assert!(rep_1gop.decoded_probe_frames >= 2);
    assert_ffmpeg_clean_decode(&ffmpeg, &out_ts_1gop);
    let ts_1gop_frames = ffprobe_video_frame_count(&ffprobe, &out_ts_1gop);
    eprintln!("[regression_ts] 1-GOP .ts cut decoded frames = {ts_1gop_frames}");
    assert_eq!(
        ts_1gop_frames, 30,
        "1-GOP B-frame .ts cut dropped frames (expected 30, got {ts_1gop_frames})"
    );

    let two_gop = RequestedRange::new(kf[0], kf[2]).unwrap();
    let out_m2ts = dir.join("cut_2gop.m2ts");
    let (_idx, rep_2gop, _warns) =
        run_transactional_cut(&src_ts, &out_m2ts, &journal, &[two_gop], true, false);
    assert!(rep_2gop.video_stream_index >= 0);
    assert!(rep_2gop.decoded_probe_frames >= 2);
    let m2ts_2gop_frames = ffprobe_video_frame_count(&ffprobe, &out_m2ts);
    eprintln!("[regression_ts] 2-GOP .m2ts cut decoded frames = {m2ts_2gop_frames}");
    assert_eq!(
        m2ts_2gop_frames, 60,
        "2-GOP B-frame .m2ts cut dropped frames (expected 60, got {m2ts_2gop_frames})"
    );

    let caps = probe_available_encoders();
    let plan = plan_transcode(
        TranscodeConfig {
            codec: VideoCodecChoice::H264,
            quality: QualityLevel::Balanced,
            max_resolution: ResolutionCap::Source,
            max_fps: FrameRateCap::Source,
            audio: TranscodeAudioMode::Aac,
            ..Default::default()
        },
        1.0,
        full.video_width,
        full.video_height,
        true,
        Some("aac"),
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan .ts transcode");
    let out_ts_mp4 = dir.join("ts_transcode_10_40.mp4");
    let tc_req = RequestedRange::new(FrameIndex(10), FrameIndex(40)).unwrap();
    let tc_report = export_transcode_to_path_with_report(
        &full.index,
        &src_ts,
        &[tc_req],
        &enabled,
        TranscodeExportOptions {
            plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &out_ts_mp4,
        &cancel,
        |_| {},
    )
    .expect("transcode B-frame .ts");
    let rep_tc =
        verify_staged_file(&out_ts_mp4, &tc_report.join_points_sec).expect("verify .ts transcode");
    assert!(rep_tc.decoded_probe_frames >= 2);
    let ts_tc_frames = ffprobe_video_frame_count(&ffprobe, &out_ts_mp4);
    eprintln!("[regression_ts] B-frame .ts transcode [10,40) frames = {ts_tc_frames}");
    assert_eq!(ts_tc_frames, 30);

    let t_start = decode_single_thumbnail(&src_ts, 0.2, 160, 90).expect("ts thumb at 0.2s");
    let t_mid = decode_single_thumbnail(&src_ts, 2.5, 160, 90).expect("ts thumb at 2.5s");
    let t_end = decode_single_thumbnail(&src_ts, 5.5, 160, 90).expect("ts thumb at 5.5s");
    assert!(t_start.iter().any(|&b| b > 20));
    assert!(t_mid.iter().any(|&b| b > 20));
    assert!(t_end.iter().any(|&b| b > 20));
    assert_ne!(
        t_start, t_mid,
        ".ts thumbnails at 0.2s and 2.5s must differ"
    );
    assert_ne!(t_mid, t_end, ".ts thumbnails at 2.5s and 5.5s must differ");

    let (thumb_worker, thumb_rx) = ThumbWorker::spawn();
    thumb_worker.request_tiles(
        JobGen(1),
        src_ts.clone(),
        160,
        90,
        true,
        vec![
            (
                ThumbKey {
                    lod: 2,
                    tile_idx: 0,
                },
                1.2,
            ),
            (
                ThumbKey {
                    lod: 2,
                    tile_idx: 1,
                },
                1.5,
            ),
            (
                ThumbKey {
                    lod: 2,
                    tile_idx: 2,
                },
                1.8,
            ),
        ],
    );
    let mut exact_tiles = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while exact_tiles.len() < 3 && Instant::now() < deadline {
        if let Ok(frame) = thumb_rx.recv_timeout(Duration::from_millis(200)) {
            exact_tiles.push(frame);
        }
    }
    assert_eq!(exact_tiles.len(), 3, "expected 3 exact .ts thumbnails");
    for pair in exact_tiles.windows(2) {
        assert_ne!(
            pair[0].bgra, pair[1].bgra,
            "adjacent exact .ts tiles at {:.2}s and {:.2}s returned identical frames",
            pair[0].time_sec, pair[1].time_sec
        );
    }

    let out_zero_remux = dir.join("zero_video_remux.ts");
    let c_src = std::ffi::CString::new(src_ts.to_str().unwrap()).unwrap();
    let c_dst = std::ffi::CString::new(out_zero_remux.to_str().unwrap()).unwrap();
    let past_eof_seg = shear_media_sys::ShearCutSegment {
        start_pts: 90_000 * 60,
        end_pts: 90_000 * 62,
    };
    let enabled_u32: Vec<u32> = enabled.iter().map(|s| s.0).collect();
    let cancel_i32: i32 = 0;
    let mut err_buf = [0 as std::ffi::c_char; 512];
    // SAFETY: All pointers stay valid for the synchronous FFI call.
    let rc_zero = unsafe {
        shear_media_sys::shear_remux_segments_ex(
            c_src.as_ptr(),
            c_dst.as_ptr(),
            &past_eof_seg,
            1,
            enabled_u32.as_ptr(),
            enabled_u32.len(),
            0,
            0,
            1,
            1,
            0,
            &cancel_i32,
            None,
            std::ptr::null_mut(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    assert_ne!(
        rc_zero,
        shear_media_sys::SHEAR_OK,
        "shear_remux_segments_ex must fail when video_enabled != 0 and 0 video packets are written"
    );

    let zero_vid_mkv = dir.join("zero_video_header_only.mkv");
    let st_zv = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&src_ts)
        .args(["-c", "copy", "-bsf:v", "noise=drop=1"])
        .arg(&zero_vid_mkv)
        .status()
        .expect("synthesize 0-video-packet MKV");
    assert!(st_zv.success(), "ffmpeg 0-video-packet synthesis failed");
    let zv_verify = verify_staged_file(&zero_vid_mkv, &[]);
    assert!(
        zv_verify.is_err(),
        "verify_staged_file must fail when a video stream exists with 0 decodable video frames, got: {zv_verify:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regression_transcode_cfr_retains_final_frame_mp4_and_mkv() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 requires ffmpeg/ffprobe"
        );
        return;
    };

    let dir = temp_test_dir("cfr_final_frame");
    let cancel = AtomicBool::new(false);
    let caps = probe_available_encoders();

    for ext in ["mp4", "mkv"] {
        let src = dir.join(format!("cfr30.{ext}"));
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30:duration=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=4",
                "-c:v",
                "libx264",
                "-g",
                "30",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&src)
            .status()
            .expect("synthesize 30fps CFR clip");
        assert!(status.success(), "ffmpeg 30fps CFR .{ext} synthesis failed");

        let full = index_media_full(&src, &cancel).expect("index CFR clip");
        assert_eq!(full.index.frame_count(), 120, ".{ext} expected 120 frames");
        let enabled: Vec<_> = full
            .index
            .streams
            .iter()
            .filter(|s| s.default_enabled)
            .map(|s| s.index)
            .collect();

        for (start, end, expected) in [
            (10usize, 40usize, 30u64),
            (59, 61, 2),
            (61, 62, 1),
            (0, 90, 90),
        ] {
            let req = RequestedRange::new(FrameIndex(start), FrameIndex(end)).unwrap();
            let slice_sec = (full.index.boundary_pts(req.end()).to_seconds()
                - full.index.boundary_pts(req.start()).to_seconds())
            .max(0.05);
            let plan = plan_transcode(
                TranscodeConfig {
                    codec: VideoCodecChoice::H264,
                    quality: QualityLevel::Balanced,
                    max_resolution: ResolutionCap::Source,
                    max_fps: FrameRateCap::Source,
                    audio: TranscodeAudioMode::Aac,
                    ..Default::default()
                },
                slice_sec,
                full.video_width,
                full.video_height,
                true,
                Some("aac"),
                ExportSpeed::Normal,
                caps,
            )
            .expect("plan CFR transcode");

            let out = dir.join(format!("cfr_{ext}_{start}_{end}.mp4"));
            let report = export_transcode_to_path_with_report(
                &full.index,
                &src,
                &[req],
                &enabled,
                TranscodeExportOptions {
                    plan,
                    speed: ExportSpeed::Normal,
                    rotation_cw_deg: 0,
                    crop: None,
                    strip_metadata: false,
                },
                &out,
                &cancel,
                |_| {},
            )
            .unwrap_or_else(|e| panic!("transcode .{ext} [{start},{end}) failed: {e}"));

            let verify = verify_staged_file(&out, &report.join_points_sec)
                .unwrap_or_else(|e| panic!("verify .{ext} [{start},{end}) failed: {e}"));
            assert!(verify.decoded_probe_frames >= 1);

            let actual = ffprobe_video_frame_count(&ffprobe, &out);
            eprintln!(
                "[regression_cfr] .{ext} [{start},{end}) -> {actual} frames (expected {expected})"
            );
            assert_eq!(
                actual, expected,
                ".{ext} [{start},{end}) frame count mismatch: got {actual}, expected {expected}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regression_transcode_surfaces_mpeg4_fallback_on_32x32() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 requires ffmpeg/ffprobe"
        );
        return;
    };

    let dir = temp_test_dir("mpeg4_fallback_32x32");
    let cancel = AtomicBool::new(false);
    let caps = probe_available_encoders();

    let tiny_src = dir.join("tiny_32x32.mp4");
    let st_tiny = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=32x32:rate=30:duration=2",
            "-c:v",
            "libx264",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&tiny_src)
        .status()
        .expect("synthesize 32x32 MP4");
    assert!(st_tiny.success(), "ffmpeg 32x32 synthesis failed");

    let tiny_idx = index_media_full(&tiny_src, &cancel).expect("index 32x32 MP4");
    let tiny_enabled: Vec<_> = tiny_idx
        .index
        .streams
        .iter()
        .filter(|s| s.default_enabled)
        .map(|s| s.index)
        .collect();
    let tiny_req =
        RequestedRange::new(FrameIndex(0), FrameIndex(tiny_idx.index.frame_count())).unwrap();
    let tiny_plan = plan_transcode(
        TranscodeConfig {
            codec: VideoCodecChoice::H264,
            quality: QualityLevel::Balanced,
            max_resolution: ResolutionCap::Source,
            max_fps: FrameRateCap::Source,
            audio: TranscodeAudioMode::Mute,
            ..Default::default()
        },
        2.0,
        tiny_idx.video_width,
        tiny_idx.video_height,
        false,
        None,
        ExportSpeed::Normal,
        caps,
    )
    .expect("plan 32x32 transcode");

    let tiny_out = dir.join("tiny_out.mp4");
    let tiny_report = export_transcode_to_path_with_report(
        &tiny_idx.index,
        &tiny_src,
        &[tiny_req],
        &tiny_enabled,
        TranscodeExportOptions {
            plan: tiny_plan,
            speed: ExportSpeed::Normal,
            rotation_cw_deg: 0,
            crop: None,
            strip_metadata: false,
        },
        &tiny_out,
        &cancel,
        |_| {},
    )
    .expect("transcode 32x32 MP4");
    let tiny_verify = verify_staged_file(&tiny_out, &tiny_report.join_points_sec)
        .expect("verify 32x32 transcode");
    assert!(tiny_verify.decoded_probe_frames >= 1);
    let tiny_codec = ffprobe_video_codec_name(&ffprobe, &tiny_out);
    eprintln!(
        "[regression_32x32] used_mpeg4_fallback={} codec={tiny_codec}",
        tiny_report.used_mpeg4_fallback
    );
    assert_eq!(
        tiny_report.used_mpeg4_fallback,
        tiny_codec == "mpeg4",
        "used_mpeg4_fallback ({}) must exactly match actual output codec ({tiny_codec})",
        tiny_report.used_mpeg4_fallback
    );
    #[cfg(windows)]
    {
        assert!(
            tiny_report.used_mpeg4_fallback,
            "expected h264_mf to reject 32x32 and report used_mpeg4_fallback=true (codec={tiny_codec})"
        );
        assert_eq!(tiny_codec, "mpeg4");
    }

    if caps.h264_mf {
        let std_src = dir.join("std_320x180.mp4");
        let st_std = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30:duration=2",
                "-c:v",
                "libx264",
                "-g",
                "30",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&std_src)
            .status()
            .expect("synthesize 320x180 MP4");
        assert!(st_std.success());
        let std_idx = index_media_full(&std_src, &cancel).expect("index 320x180 MP4");
        let std_enabled: Vec<_> = std_idx
            .index
            .streams
            .iter()
            .filter(|s| s.default_enabled)
            .map(|s| s.index)
            .collect();
        let std_req =
            RequestedRange::new(FrameIndex(0), FrameIndex(std_idx.index.frame_count())).unwrap();
        let std_plan = plan_transcode(
            TranscodeConfig {
                codec: VideoCodecChoice::H264,
                quality: QualityLevel::Balanced,
                max_resolution: ResolutionCap::Source,
                max_fps: FrameRateCap::Source,
                audio: TranscodeAudioMode::Mute,
                ..Default::default()
            },
            2.0,
            std_idx.video_width,
            std_idx.video_height,
            false,
            None,
            ExportSpeed::Normal,
            caps,
        )
        .expect("plan 320x180 transcode");
        let std_out = dir.join("std_out.mp4");
        let std_report = export_transcode_to_path_with_report(
            &std_idx.index,
            &std_src,
            &[std_req],
            &std_enabled,
            TranscodeExportOptions {
                plan: std_plan,
                speed: ExportSpeed::Normal,
                rotation_cw_deg: 0,
                crop: None,
                strip_metadata: false,
            },
            &std_out,
            &cancel,
            |_| {},
        )
        .expect("transcode 320x180 MP4");
        assert!(
            !std_report.used_mpeg4_fallback,
            "standard 320x180 H.264 encode must not report mpeg4 fallback"
        );
        assert_eq!(ffprobe_video_codec_name(&ffprobe, &std_out), "h264");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regression_hevc_open_gop_cra_end_boundary_preserves_rasl_frames() {
    if !ensure_media_runtime() {
        return;
    }
    let (Some(ffmpeg), Some(ffprobe)) = (ffmpeg_cli(), ffprobe_cli()) else {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 requires ffmpeg/ffprobe"
        );
        return;
    };
    let Some(clip) = ensure_hdr10_hevc_fixture() else {
        return;
    };

    let cancel = AtomicBool::new(false);
    let full = index_media_full(&clip, &cancel).expect("full index HDR10 HEVC MKV");
    let kf = full.index.keyframes();
    assert!(kf.len() >= 2, "expected >= 2 keyframes in HEVC fixture");
    let cra_kf = kf[1];
    assert_eq!(
        full.index.frame(cra_kf).unwrap().gop_kind,
        GopKind::OpenGopWithLeadingFrames,
        "expected kf[1] ({cra_kf:?}) to be Open-GOP CRA"
    );

    let dir = temp_test_dir("hevc_cra_end");
    let journal = dir.join("journal.tsv");

    let req = RequestedRange::new(FrameIndex(0), cra_kf).unwrap();
    let out_single = dir.join("hevc_cra_end_single.mkv");
    let v_only_plan = build_export_plan(
        &full.index,
        clip.clone(),
        CutMode::KeyframeAligned,
        &[req],
        true,
        vec![full.index.primary_video_stream],
        OutputPolicy::NewFile(out_single.clone()),
    )
    .expect("build CRA-end video plan");
    let single_joins = remux_plan_to_path(
        &full.index,
        &v_only_plan,
        RemuxOptions::default(),
        &out_single,
        &cancel,
        |_| {},
    )
    .expect("remux HEVC CRA-end cut");
    let rep_single = verify_staged_file(&out_single, &single_joins).expect("verify CRA-end cut");
    assert!(rep_single.decoded_probe_frames >= 2);
    assert_ffmpeg_clean_decode(&ffmpeg, &out_single);
    let single_frames = ffprobe_video_frame_count(&ffprobe, &out_single);
    eprintln!(
        "[regression_hevc_cra] [0, {}) lossless cut decoded frames = {single_frames}",
        cra_kf.0
    );
    assert!(
        single_frames >= cra_kf.0 as u64,
        "HEVC Open-GOP cut [0, {}) dropped RASL frames: decoded {single_frames}",
        cra_kf.0
    );
    assert_eq!(
        single_frames,
        cra_kf.0 as u64 + 1,
        "expected {} frames (all {} requested frames including RASL + 1 referenced CRA), got {single_frames}",
        cra_kf.0 + 1,
        cra_kf.0
    );

    if kf.len() >= 3 {
        let seg_a = RequestedRange::new(FrameIndex(0), cra_kf).unwrap();
        let seg_b = RequestedRange::new(kf[2], FrameIndex(full.index.frame_count())).unwrap();
        let out_merge = dir.join("hevc_cra_end_merge.mkv");
        let merge_plan = build_export_plan(
            &full.index,
            clip.clone(),
            CutMode::KeyframeAligned,
            &[seg_a, seg_b],
            true,
            vec![full.index.primary_video_stream],
            OutputPolicy::NewFile(out_merge.clone()),
        )
        .expect("build CRA-end merge plan");
        let merge_joins = remux_plan_to_path(
            &full.index,
            &merge_plan,
            RemuxOptions::default(),
            &out_merge,
            &cancel,
            |_| {},
        )
        .expect("remux HEVC CRA-end merge");
        let rep_merge = verify_staged_file(&out_merge, &merge_joins).expect("verify CRA-end merge");
        assert!(rep_merge.decoded_probe_frames >= 2);
        assert_ffmpeg_clean_decode(&ffmpeg, &out_merge);
        let merge_frames = ffprobe_video_frame_count(&ffprobe, &out_merge);
        eprintln!("[regression_hevc_cra] multi-segment CRA-end merge frames = {merge_frames}");
        assert!(merge_frames >= cra_kf.0 as u64);
    }

    let out_av = dir.join("hevc_cra_end_av.mkv");
    let (_idx, rep_av, _warns) =
        run_transactional_cut(&clip, &out_av, &journal, &[req], true, false);
    assert!(rep_av.decoded_probe_frames >= 2);
    assert_eq!(
        ffprobe_video_frame_count(&ffprobe, &out_av),
        cra_kf.0 as u64 + 1
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regression_mkv_nonzero_start_time_reports_true_duration() {
    if !ensure_media_runtime() {
        return;
    }
    let Some(ffmpeg) = ffmpeg_cli() else {
        assert!(
            !require_golden_fixtures(),
            "SHEAR_REQUIRE_GOLDEN_FIXTURES=1 requires ffmpeg"
        );
        return;
    };

    let dir = temp_test_dir("mkv_offset10");
    let src = dir.join("offset10.mkv");
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-c:v",
            "libx264",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-output_ts_offset",
            "10",
        ])
        .arg(&src)
        .status()
        .expect("synthesize offset10.mkv");
    assert!(status.success(), "ffmpeg offset10.mkv synthesis failed");

    let cancel = AtomicBool::new(false);
    let fast = index_media_fast(&src, &cancel).expect("fast index offset10.mkv");
    let full = index_media_full(&src, &cancel).expect("full index offset10.mkv");
    let fast_dur = fast.index.duration.to_seconds();
    let full_dur = full.index.duration.to_seconds();
    let fast_start = fast.index.start_time.to_seconds();
    let full_start = full.index.start_time.to_seconds();
    eprintln!(
        "[regression_offset10] fast: start={fast_start:.3}s dur={fast_dur:.3}s | full: start={full_start:.3}s dur={full_dur:.3}s"
    );

    assert!(
        (3.8..=4.2).contains(&fast_dur),
        "fast index offset10.mkv inflated duration: {fast_dur:.3}s (expected ~4.0s)"
    );
    assert!(
        (3.8..=4.2).contains(&full_dur),
        "full index offset10.mkv inflated duration: {full_dur:.3}s (expected ~4.0s)"
    );
    assert!(
        (9.8..=10.2).contains(&fast_start) && (9.8..=10.2).contains(&full_start),
        "expected ~10.0s start_time, got fast={fast_start:.3}s full={full_start:.3}s"
    );

    if let Some(vfr) = ensure_vfr_h264_fixture() {
        let vfr_fast = index_media_fast(&vfr, &cancel).expect("fast index VFR");
        let vfr_full = index_media_full(&vfr, &cancel).expect("full index VFR");
        assert!(
            (vfr_fast.index.duration.to_seconds() - vfr_full.index.duration.to_seconds()).abs()
                < 0.25,
            "VFR fast vs full duration mismatch: fast={:.3}s full={:.3}s",
            vfr_fast.index.duration.to_seconds(),
            vfr_full.index.duration.to_seconds()
        );
    }
    if let Some(hdr) = ensure_hdr10_hevc_fixture() {
        let hdr_fast = index_media_fast(&hdr, &cancel).expect("fast index HDR10");
        let hdr_full = index_media_full(&hdr, &cancel).expect("full index HDR10");
        assert!(
            (hdr_fast.index.duration.to_seconds() - hdr_full.index.duration.to_seconds()).abs()
                < 0.25,
            "HDR10 fast vs full duration mismatch: fast={:.3}s full={:.3}s",
            hdr_fast.index.duration.to_seconds(),
            hdr_full.index.duration.to_seconds()
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

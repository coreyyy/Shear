use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::container::{
    ContainerFormat, audio_container_for, audio_copy_refusal, subtitle_copy_refusal,
    unsupported_codec_labels, video_copy_refusal,
};
use crate::index::{StreamInfo, StreamKind, VideoPicture};
use crate::path_identity::paths_collide;

/// A video track a merge copies, as its clip's probe describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeVideoStream {
    pub codec: Option<String>,
    pub picture: VideoPicture,
}

/// An audio track a merge copies, as its clip's probe describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeAudioStream {
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    /// Bits of each sample that lossless audio keeps; `None` for lossy audio.
    pub bits_per_sample: Option<u16>,
    /// FFmpeg's name for the samples it decodes to, such as `s16` or `fltp`.
    pub sample_format: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MergeClipEntry {
    pub path: PathBuf,
    pub duration_sec: f64,
    pub file_bytes: u64,
    pub has_video: bool,
    pub fps_approx: Option<u32>,
    /// Every video track a merge copies, in file order. Cover art is no video track.
    pub video_streams: Vec<MergeVideoStream>,
    /// Every audio track a merge copies, in file order.
    pub audio_streams: Vec<MergeAudioStream>,
    /// Every subtitle track a merge copies, in file order.
    pub subtitle_codecs: Vec<String>,
    pub container: Option<ContainerFormat>,
    pub probe_error: Option<String>,
    /// Video frames an edit list hides before the clip's first presented frame.
    pub hidden_lead_in_frames: u32,
    /// Video frames an edit list hides after the clip's last presented frame.
    pub hidden_trailing_frames: u32,
}

impl MergeClipEntry {
    /// An entry for the clip at `path` holding every track a merge copies from its probed
    /// `streams`, in file order: every video track but cover art, and every audio and subtitle
    /// track. The caller fills in the clip's length, size and frame rate.
    #[must_use]
    pub fn from_streams(path: PathBuf, streams: &[StreamInfo]) -> Self {
        let of_kind = |kind| streams.iter().filter(move |s: &&StreamInfo| s.kind == kind);
        let named = |s: &StreamInfo| Some(s.codec_name.clone()).filter(|c| !c.is_empty());
        Self {
            container: ContainerFormat::from_extension(&path),
            path,
            duration_sec: 0.0,
            file_bytes: 0,
            has_video: false,
            fps_approx: None,
            video_streams: of_kind(StreamKind::Video)
                .map(|s| MergeVideoStream {
                    codec: named(s),
                    picture: s.picture.clone().unwrap_or_default(),
                })
                .collect(),
            audio_streams: of_kind(StreamKind::Audio)
                .map(|s| MergeAudioStream {
                    codec: named(s),
                    sample_rate: s.sample_rate,
                    channels: s.channels,
                    bits_per_sample: s.bits_per_sample,
                    sample_format: s.sample_format.clone(),
                })
                .collect(),
            subtitle_codecs: of_kind(StreamKind::Subtitle)
                .map(|s| s.codec_name.clone())
                .collect(),
            probe_error: None,
            hidden_lead_in_frames: 0,
            hidden_trailing_frames: 0,
        }
    }

    /// Whether the clip holds a video track a merge copies.
    fn copies_video(&self) -> bool {
        self.has_video || !self.video_streams.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeCompatibility {
    pub ready: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub suggested_container: ContainerFormat,
}

fn norm_codec(codec: Option<&str>) -> Option<String> {
    codec
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn display_codec(codec: Option<&str>) -> String {
    norm_codec(codec).unwrap_or_else(|| "unknown".to_owned())
}

fn clip_label(entry: &MergeClipEntry, idx: usize) -> String {
    entry
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("Clip {}", idx + 1), str::to_owned)
}

/// Why a stream copy of `clips` into `container` would fail: the rules single-file Export
/// enforces, in its words, applied to every track the merge copies.
fn stream_copy_refusals(container: ContainerFormat, clips: &[&MergeClipEntry]) -> Vec<String> {
    let label = container.label();
    if container.is_audio_only() && clips.iter().any(|c| c.copies_video()) {
        return vec![format!("{label} is audio-only and cannot copy video.")];
    }
    let video = clips
        .iter()
        .flat_map(|c| &c.video_streams)
        .filter_map(|v| v.codec.as_deref());
    let audio = clips
        .iter()
        .flat_map(|c| &c.audio_streams)
        .filter_map(|a| norm_codec(a.codec.as_deref()));
    let subtitles = clips.iter().flat_map(|c| &c.subtitle_codecs);
    let bad_video = unsupported_codec_labels(video, |c| container.copies_video(c));
    let bad_audio = unsupported_codec_labels(audio, |c| container.copies_audio(c));
    let mut refusals = Vec::new();
    if !bad_video.is_empty() {
        refusals.push(video_copy_refusal(container, &bad_video));
    }
    if !bad_audio.is_empty() {
        refusals.push(audio_copy_refusal(container, &bad_audio));
    }
    if container.holds_one_audio_track()
        && let Some(tracks) = clips.iter().map(|c| c.audio_streams.len()).find(|&n| n > 1)
    {
        refusals.push(format!("{label} supports 1 audio track ({tracks} found)."));
    }
    if container.is_audio_only() {
        if clips.iter().any(|c| !c.subtitle_codecs.is_empty()) {
            refusals.push(format!("{label} cannot store subtitles."));
        }
    } else {
        let bad_subtitles = unsupported_codec_labels(subtitles, |c| container.copies_subtitle(c));
        if !bad_subtitles.is_empty() {
            refusals.push(subtitle_copy_refusal(container, &bad_subtitles));
        }
    }
    refusals
}

/// The container a merge of `entries` writes unless the user picks another destination: the
/// clips' own when they share one that copies all their tracks, else for video the first of MKV,
/// MP4 (`mov_text` subtitles) and MOV (`mov_text` beside ProRes or PCM) that copies them all, else
/// the first clip's audio container or the one for its audio codec, and else MKV.
#[must_use]
pub fn suggest_merge_container(entries: &[MergeClipEntry]) -> ContainerFormat {
    let Some(first) = entries.first() else {
        return ContainerFormat::Mkv;
    };
    let clips: Vec<&MergeClipEntry> = entries.iter().collect();
    let copies_every_clip = |c| stream_copy_refusals(c, &clips).is_empty();
    if let Some(c) = first.container
        && entries.iter().all(|e| e.container == Some(c))
        && copies_every_clip(c)
    {
        return c;
    }
    if entries.iter().any(|e| e.has_video) {
        return [
            ContainerFormat::Mkv,
            ContainerFormat::Mp4,
            ContainerFormat::Mov,
        ]
        .into_iter()
        .find(|&c| copies_every_clip(c))
        .unwrap_or(ContainerFormat::Mkv);
    }
    if let Some(c) = first.container
        && c.is_audio_only()
        && copies_every_clip(c)
    {
        return c;
    }
    first
        .audio_streams
        .first()
        .and_then(|a| norm_codec(a.codec.as_deref()))
        .map(|codec| audio_container_for(&codec))
        .filter(|&c| copies_every_clip(c))
        .unwrap_or(ContainerFormat::Mkv)
}

/// Whether a merge of `entries` decodes their samples and encodes them as one new FLAC stream
/// instead of copying packets, as Shear does when the first clip's only track is FLAC audio:
/// copied FLAC frames would restart their numbering at every join. Any clip that differs from
/// the first is refused, so the first decides.
#[must_use]
pub fn merge_uses_lossless_flac_reencode(entries: &[MergeClipEntry]) -> bool {
    entries.first().is_some_and(|first| {
        !first.copies_video()
            && first.subtitle_codecs.is_empty()
            && matches!(
                first.audio_streams.as_slice(),
                [only] if norm_codec(only.codec.as_deref()).as_deref() == Some("flac")
            )
    })
}

/// The values of `field` in `first` and in the first of `rest` where it differs.
fn first_difference<'a, T: PartialEq>(
    first: &'a MergeClipEntry,
    rest: &[&'a MergeClipEntry],
    field: impl Fn(&'a MergeClipEntry) -> T,
) -> Option<(T, T)> {
    let reference = field(first);
    let other = rest.iter().map(|c| field(c)).find(|v| *v != reference)?;
    Some((reference, other))
}

/// The first known value of `field` across `first` and `rest`, and the first known value that
/// differs from it: a clip whose value is unknown neither matches nor masks a mismatch. FFmpeg's
/// merge compares its clips the same way.
fn first_known_difference<'a, T: PartialEq>(
    first: &'a MergeClipEntry,
    rest: &[&'a MergeClipEntry],
    field: impl Fn(&'a MergeClipEntry) -> Option<T>,
) -> Option<(T, T)> {
    let mut known = std::iter::once(first)
        .chain(rest.iter().copied())
        .filter_map(field);
    let reference = known.next()?;
    let other = known.find(|v| *v != reference)?;
    Some((reference, other))
}

/// How a refusal names track `track` of a clip's `tracks` tracks of `kind`.
fn track_label(kind: &str, track: usize, tracks: usize) -> String {
    if tracks == 1 {
        kind.to_owned()
    } else {
        format!("{kind} track {}", track + 1)
    }
}

/// Every video clip must hold the same video tracks, each with the same codec, size, pixel format
/// and rotation, for one decoder per track to play the merge.
fn check_video_stream_parity(clips: &[&MergeClipEntry], errors: &mut Vec<String>) {
    let Some((&first, rest)) = clips.split_first() else {
        return;
    };
    if let Some((a, b)) = first_difference(first, rest, |c| c.video_streams.len()) {
        errors.push(format!("Video track counts differ ({a} vs {b})."));
        return;
    }
    let tracks = first.video_streams.len();
    for track in 0..tracks {
        let what = track_label("Video", track, tracks);
        let picture = |c: &MergeClipEntry| c.video_streams[track].picture.clone();
        if let Some((a, b)) = first_difference(first, rest, |c| {
            norm_codec(c.video_streams[track].codec.as_deref())
        }) {
            errors.push(format!(
                "{what} codecs differ ({} vs {}).",
                display_codec(a.as_deref()),
                display_codec(b.as_deref()),
            ));
        }
        if let Some(((w1, h1), (w2, h2))) = first_known_difference(first, rest, |c| {
            let p = picture(c);
            (p.width > 0).then_some((p.width, p.height))
        }) {
            errors.push(format!(
                "{what} resolutions differ ({w1}x{h1} vs {w2}x{h2})."
            ));
        }
        if let Some((a, b)) = first_known_difference(first, rest, |c| picture(c).pixel_format) {
            errors.push(format!("{what} pixel formats differ ({a} vs {b})."));
        }
        if let Some((a, b)) =
            first_difference(first, rest, |c| picture(c).rotation_deg.rem_euclid(360))
        {
            errors.push(format!("{what} rotations differ ({a}° vs {b}°)."));
        }
    }
}

/// Every clip must hold the same audio tracks, each with the same codec, rate, channels, depth and
/// sample format, for one decoder per track to play the merge.
fn check_audio_stream_parity(clips: &[&MergeClipEntry], errors: &mut Vec<String>) {
    let Some((&first, rest)) = clips.split_first() else {
        return;
    };
    if let Some((a, b)) = first_difference(first, rest, |c| c.audio_streams.len()) {
        errors.push(if a == 0 || b == 0 {
            "Some clips have audio while others are silent.".to_owned()
        } else {
            format!("Audio track counts differ ({a} vs {b}).")
        });
        return;
    }
    let tracks = first.audio_streams.len();
    for track in 0..tracks {
        let what = track_label("Audio", track, tracks);
        let stream = |c: &'_ MergeClipEntry| c.audio_streams[track].clone();
        let codecs = first_difference(first, rest, |c| norm_codec(stream(c).codec.as_deref()));
        if let Some((a, b)) = &codecs {
            errors.push(format!(
                "{what} codecs differ ({} vs {}).",
                display_codec(a.as_deref()),
                display_codec(b.as_deref()),
            ));
        }
        if let Some((a, b)) = first_known_difference(first, rest, |c| stream(c).sample_rate) {
            errors.push(format!("{what} sample rates differ ({a} Hz vs {b} Hz)."));
        }
        if let Some((a, b)) = first_known_difference(first, rest, |c| stream(c).channels) {
            errors.push(format!("{what} channel counts differ ({a} ch vs {b} ch)."));
        }
        // Lossy audio has no depth to compare.
        let depths = first_known_difference(first, rest, |c| stream(c).bits_per_sample);
        if let Some((a, b)) = depths {
            errors.push(format!("{what} bit depths differ ({a}-bit vs {b}-bit)."));
        }
        // Another codec or depth decodes to other samples too, so names the difference already.
        if codecs.is_none()
            && depths.is_none()
            && let Some((a, b)) = first_known_difference(first, rest, |c| stream(c).sample_format)
        {
            errors.push(format!("{what} sample formats differ ({a} vs {b})."));
        }
    }
}

/// Every clip must hold the same subtitle tracks, each with the same codec.
fn check_subtitle_parity(clips: &[&MergeClipEntry], errors: &mut Vec<String>) {
    let Some((&first, rest)) = clips.split_first() else {
        return;
    };
    if let Some((a, b)) = first_difference(first, rest, |c| c.subtitle_codecs.len()) {
        errors.push(format!("Subtitle track counts differ ({a} vs {b})."));
        return;
    }
    let tracks = first.subtitle_codecs.len();
    for track in 0..tracks {
        if let Some((a, b)) = first_difference(first, rest, |c| {
            norm_codec(Some(c.subtitle_codecs[track].as_str()))
        }) {
            let what = track_label("Subtitle", track, tracks);
            errors.push(format!(
                "{what} codecs differ ({} vs {}).",
                display_codec(a.as_deref()),
                display_codec(b.as_deref()),
            ));
        }
    }
}

/// Names the format a merge into `output` writes: its container, or else its extension.
#[must_use]
pub fn merge_output_label(output: &Path) -> String {
    if let Some(container) = ContainerFormat::from_extension(output) {
        return container.label().to_owned();
    }
    output
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map_or_else(|| "this format".to_owned(), str::to_ascii_uppercase)
}

/// Checks that `entries` merge losslessly into `output`, the destination the user chose, or into
/// the suggested container when `output` is `None`.
#[must_use]
pub fn check_merge_compatibility(
    entries: &[MergeClipEntry],
    output: Option<&Path>,
) -> MergeCompatibility {
    let suggested_container = suggest_merge_container(entries);
    let output_label = output.map_or_else(
        || suggested_container.label().to_owned(),
        merge_output_label,
    );
    // An extension Shear does not model leaves FFmpeg to judge the codecs.
    let target_container =
        output.map_or(Some(suggested_container), ContainerFormat::from_extension);
    let output_hides_lead_in =
        target_container.is_some_and(ContainerFormat::supports_leading_video_edit_list);
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if entries.len() < 2 {
        errors.push("Add at least 2 clips to merge.".to_owned());
    }

    let mut probed = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        if let Some(err) = &entry.probe_error {
            errors.push(format!(
                "Failed to inspect {}: {err}",
                clip_label(entry, idx)
            ));
            continue;
        }
        // Only the output's own edit list, which comes from the first clip, can hide a lead-in,
        // and only an MP4-family output writes one. Nothing hides trailing frames: the next clip,
        // or the output's end, follows them.
        if entry.hidden_trailing_frames > 0 {
            errors.push(format!(
                "{} ends between keyframes ({} hidden trailing frames); a lossless merge would expose hidden trailing frames. Re-export it to end on a keyframe.",
                clip_label(entry, idx),
                entry.hidden_trailing_frames
            ));
        } else if entry.hidden_lead_in_frames > 0 && !output_hides_lead_in {
            errors.push(format!(
                "{} starts between keyframes ({} hidden lead-in frames); {output_label} cannot hide lead-in frames. Re-export it to start on a keyframe.",
                clip_label(entry, idx),
                entry.hidden_lead_in_frames
            ));
        } else if idx > 0 && entry.hidden_lead_in_frames > 0 {
            errors.push(format!(
                "{} starts between keyframes; a lossless merge would play the {} lead-in frames its edit list hides. Move it first or re-export it to start on a keyframe.",
                clip_label(entry, idx),
                entry.hidden_lead_in_frames
            ));
        }
        probed.push(entry);
    }

    if probed.len() < 2 {
        return MergeCompatibility {
            ready: false,
            errors,
            warnings,
            suggested_container,
        };
    }

    let any_video = probed.iter().any(|e| e.has_video);
    let any_audio_only = probed.iter().any(|e| !e.has_video);
    if any_video && any_audio_only {
        errors.push("Cannot merge video clips with audio-only clips.".to_owned());
    }

    let video_clips: Vec<&MergeClipEntry> =
        probed.iter().copied().filter(|e| e.has_video).collect();
    if video_clips.len() > 1 {
        check_video_stream_parity(&video_clips, &mut errors);

        let mut min_fps: Option<u32> = None;
        let mut max_fps: Option<u32> = None;
        for clip in &video_clips {
            if let Some(fps) = clip.fps_approx.filter(|&f| f > 0) {
                min_fps = Some(min_fps.map_or(fps, |m| m.min(fps)));
                max_fps = Some(max_fps.map_or(fps, |m| m.max(fps)));
            }
        }
        if let (Some(lo), Some(hi)) = (min_fps, max_fps)
            && hi.saturating_sub(lo) > 1
        {
            warnings.push(format!(
                "Frame rates differ ({lo} fps vs {hi} fps); output will be variable frame rate."
            ));
        }
    }

    // Tracks pair up only among clips of one kind: video clips, or else audio-only ones.
    let same_kind = if any_video { &video_clips } else { &probed };
    check_audio_stream_parity(same_kind, &mut errors);
    check_subtitle_parity(same_kind, &mut errors);

    if let Some(container) = target_container {
        errors.extend(stream_copy_refusals(container, &probed));
    }

    MergeCompatibility {
        ready: errors.is_empty(),
        errors,
        warnings,
        suggested_container,
    }
}

/// Builds a non-colliding `<dir>/<stem>-merged.<ext>` output path named for the first clip. `dir` is
/// `output_dir`, or else the first clip's folder.
#[must_use]
pub fn suggested_merge_output_path(
    entries: &[MergeClipEntry],
    container: ContainerFormat,
    output_dir: Option<&Path>,
) -> Option<PathBuf> {
    let first = &entries.first()?.path;
    if first.as_os_str().is_empty() {
        return None;
    }

    let base_stem = match first.file_stem() {
        Some(stem) if !stem.is_empty() => stem.to_os_string(),
        _ => OsString::from("output"),
    };
    let parent = output_dir.or_else(|| first.parent().filter(|p| !p.as_os_str().is_empty()));
    let ext = container.ext();

    let make_candidate = |suffix_num: Option<usize>| -> PathBuf {
        let mut name = base_stem.clone();
        name.push("-merged");
        if let Some(n) = suffix_num {
            name.push(format!("-{n}"));
        }
        name.push(".");
        name.push(ext);
        match parent {
            Some(dir) => dir.join(name),
            None => PathBuf::from(name),
        }
    };

    let first_candidate = make_candidate(None);
    if !entries
        .iter()
        .any(|e| paths_collide(&first_candidate, &e.path))
    {
        return Some(first_candidate);
    }

    let mut n = 2usize;
    loop {
        let candidate = make_candidate(Some(n));
        if !entries.iter().any(|e| paths_collide(&candidate, &e.path)) {
            return Some(candidate);
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(codec: &str) -> MergeAudioStream {
        MergeAudioStream {
            codec: Some(codec.to_owned()),
            sample_rate: Some(48_000),
            channels: Some(2),
            bits_per_sample: None,
            sample_format: None,
        }
    }

    /// A 1920x1080 `yuv420p` video track in `codec`.
    fn video(codec: &str) -> MergeVideoStream {
        MergeVideoStream {
            codec: Some(codec.to_owned()),
            picture: VideoPicture {
                width: 1920,
                height: 1080,
                pixel_format: Some("yuv420p".to_owned()),
                rotation_deg: 0,
            },
        }
    }

    fn video_clip(path: &str) -> MergeClipEntry {
        MergeClipEntry {
            path: PathBuf::from(path),
            duration_sec: 10.0,
            file_bytes: 5_000_000,
            has_video: true,
            fps_approx: Some(30),
            video_streams: vec![video("h264")],
            audio_streams: vec![audio("aac")],
            subtitle_codecs: Vec::new(),
            container: Some(ContainerFormat::Mp4),
            probe_error: None,
            hidden_lead_in_frames: 0,
            hidden_trailing_frames: 0,
        }
    }

    fn audio_clip(path: &str, codec: &str, container: Option<ContainerFormat>) -> MergeClipEntry {
        MergeClipEntry {
            path: PathBuf::from(path),
            duration_sec: 120.0,
            file_bytes: 2_000_000,
            has_video: false,
            fps_approx: None,
            video_streams: Vec::new(),
            audio_streams: vec![audio(codec)],
            subtitle_codecs: Vec::new(),
            container,
            probe_error: None,
            hidden_lead_in_frames: 0,
            hidden_trailing_frames: 0,
        }
    }

    #[test]
    fn identical_video_clips_are_ready_and_preserve_shared_container() {
        let a = video_clip("C:/clips/part1.mp4");
        let mut b = video_clip("C:/clips/part2.mp4");
        b.video_streams[0].codec = Some("H264".to_owned());
        b.audio_streams[0].codec = Some("AAC".to_owned());
        b.video_streams[0].picture.rotation_deg = 360;

        let compat = check_merge_compatibility(&[a, b], None);
        assert!(compat.ready);
        assert!(compat.errors.is_empty());
        assert!(compat.warnings.is_empty());
        assert_eq!(compat.suggested_container, ContainerFormat::Mp4);
    }

    #[test]
    fn rejects_fewer_than_two_clips_and_probe_errors() {
        let empty = check_merge_compatibility(&[], None);
        assert!(!empty.ready);
        assert_eq!(empty.errors.len(), 1);
        assert_eq!(empty.suggested_container, ContainerFormat::Mkv);

        let one = check_merge_compatibility(&[video_clip("C:/clips/only.mp4")], None);
        assert!(!one.ready);
        assert_eq!(one.errors.len(), 1);

        let a = video_clip("C:/clips/a.mp4");
        let mut b = video_clip("C:/clips/corrupt.mp4");
        b.probe_error = Some("invalid moov atom".to_owned());
        let bad = check_merge_compatibility(&[a, b], None);
        assert!(!bad.ready);
        assert!(bad.errors.iter().any(|e| e.contains("corrupt.mp4")));
    }

    #[test]
    fn rejects_a_later_clip_whose_edit_list_hides_lead_in_frames() {
        let mut trimmed = video_clip("C:/clips/trimmed.mp4");
        trimmed.hidden_lead_in_frames = 23;
        let plain = video_clip("C:/clips/plain.mp4");

        // First in an MP4-family output, the output's own edit list hides the lead-in.
        for output in [None, Some("C:/out/merged.mp4"), Some("C:/out/merged.MOV")] {
            let first =
                check_merge_compatibility(&[trimmed.clone(), plain.clone()], output.map(Path::new));
            assert!(first.ready, "{output:?}: {:?}", first.errors);
        }

        let later = check_merge_compatibility(&[plain, trimmed], None);
        assert!(!later.ready);
        assert_eq!(
            later.errors,
            [
                "trimmed.mp4 starts between keyframes; a lossless merge would play the 23 lead-in frames its edit list hides. Move it first or re-export it to start on a keyframe."
            ]
        );
    }

    #[test]
    fn rejects_a_lead_in_in_every_position_when_the_output_cannot_hide_it() {
        let mut trimmed = video_clip("C:/clips/trimmed.mp4");
        trimmed.hidden_lead_in_frames = 25;
        let plain = video_clip("C:/clips/plain.mp4");
        let mut plain_mkv = video_clip("C:/clips/plain.mkv");
        plain_mkv.container = Some(ContainerFormat::Mkv);
        let refusal = |format: &str| {
            [format!(
                "trimmed.mp4 starts between keyframes (25 hidden lead-in frames); {format} cannot hide lead-in frames. Re-export it to start on a keyframe."
            )]
        };

        // Mixed containers merge into MKV, which has no edit list to hide the lead-in.
        for order in [
            [trimmed.clone(), plain_mkv.clone()],
            [plain_mkv, trimmed.clone()],
        ] {
            let compat = check_merge_compatibility(&order, None);
            assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
            assert!(!compat.ready);
            assert_eq!(compat.errors, refusal("MKV"));
        }

        // So does any destination the user picks outside the MP4 family, first or not: WebM with
        // the VP9 and Opus streams it can copy.
        let webm = |clip: &MergeClipEntry| MergeClipEntry {
            video_streams: vec![video("vp9")],
            audio_streams: vec![audio("opus")],
            container: Some(ContainerFormat::Webm),
            ..clip.clone()
        };
        for (output, format, [trimmed, plain]) in [
            ("C:/out/merged.mkv", "MKV", [trimmed.clone(), plain.clone()]),
            ("C:/out/merged.webm", "WebM", [webm(&trimmed), webm(&plain)]),
            ("C:/out/merged.ts", "TS", [trimmed.clone(), plain.clone()]),
        ] {
            for order in [
                [trimmed.clone(), plain.clone()],
                [plain.clone(), trimmed.clone()],
            ] {
                let compat = check_merge_compatibility(&order, Some(Path::new(output)));
                assert_eq!(Some(compat.suggested_container), plain.container);
                assert!(!compat.ready, "{output}");
                assert_eq!(compat.errors, refusal(format));
                assert!(!compat.errors[0].contains("Move it first"), "{output}");
            }
        }

        // Clips that hide nothing merge into any container.
        let compat = check_merge_compatibility(
            &[plain.clone(), plain.clone()],
            Some(Path::new("C:/out/merged.mkv")),
        );
        assert!(compat.ready, "{:?}", compat.errors);
    }

    #[test]
    fn leading_edit_lists_belong_to_the_mp4_family_only() {
        let hides: Vec<_> = [
            ContainerFormat::Mp4,
            ContainerFormat::Mkv,
            ContainerFormat::Mov,
            ContainerFormat::Webm,
            ContainerFormat::M4a,
            ContainerFormat::Opus,
            ContainerFormat::Flac,
            ContainerFormat::Mp3,
            ContainerFormat::Wav,
        ]
        .into_iter()
        .filter(|c| c.supports_leading_video_edit_list())
        .collect();
        assert_eq!(
            hides,
            [
                ContainerFormat::Mp4,
                ContainerFormat::Mov,
                ContainerFormat::M4a
            ]
        );
        for (output, label) in [
            ("C:/out/a.m4v", "MP4"),
            ("C:/out/a.mka", "MKV"),
            ("C:/out/a.webm", "WebM"),
            ("C:/out/a.m2ts", "M2TS"),
            ("C:/out/a", "this format"),
        ] {
            assert_eq!(merge_output_label(Path::new(output)), label);
        }
    }

    #[test]
    fn rejects_a_clip_whose_edit_list_hides_trailing_frames_in_any_position() {
        let mut trimmed = video_clip("C:/clips/trimmed.mp4");
        trimmed.hidden_trailing_frames = 7;
        let plain = video_clip("C:/clips/plain.mp4");
        let expected = [
            "trimmed.mp4 ends between keyframes (7 hidden trailing frames); a lossless merge would expose hidden trailing frames. Re-export it to end on a keyframe.",
        ];

        for order in [
            [trimmed.clone(), plain.clone()],
            [plain.clone(), trimmed.clone()],
        ] {
            let compat = check_merge_compatibility(&order, None);
            assert!(!compat.ready);
            assert_eq!(compat.errors, expected);
        }

        // Moving a clip that also hides a lead-in first would not help, so only re-export is offered.
        trimmed.hidden_lead_in_frames = 23;
        let later = check_merge_compatibility(&[plain, trimmed], None);
        assert_eq!(later.errors, expected);
    }

    #[test]
    fn refuses_codecs_the_destination_cannot_stream_copy() {
        let h264 = [video_clip("C:/clips/a.mp4"), video_clip("C:/clips/b.mp4")];
        let webm = check_merge_compatibility(&h264, Some(Path::new("C:/out/merged.webm")));
        assert!(!webm.ready);
        assert_eq!(
            webm.errors,
            [
                "WebM only supports VP8/VP9/AV1 video (found H.264).",
                "WebM only supports Opus/Vorbis audio (found AAC).",
            ]
        );
        for output in [
            "C:/out/merged.mp4",
            "C:/out/merged.m4v",
            "C:/out/merged.mkv",
            "C:/out/merged.MOV",
        ] {
            let compat = check_merge_compatibility(&h264, Some(Path::new(output)));
            assert!(compat.ready, "{output}: {:?}", compat.errors);
        }

        let vp9 = h264.clone().map(|clip| MergeClipEntry {
            video_streams: vec![video("VP9")],
            audio_streams: vec![audio("opus")],
            container: Some(ContainerFormat::Webm),
            ..clip
        });
        let suggested = check_merge_compatibility(&vp9, None);
        assert!(suggested.ready, "{:?}", suggested.errors);
        assert_eq!(suggested.suggested_container, ContainerFormat::Webm);
        let chosen = check_merge_compatibility(&vp9, Some(Path::new("C:/out/merged.webm")));
        assert!(chosen.ready, "{:?}", chosen.errors);
        let mp4 = check_merge_compatibility(&vp9, Some(Path::new("C:/out/merged.mp4")));
        assert!(!mp4.ready);
        assert_eq!(mp4.errors, ["MP4 cannot copy VP9 video."]);
        let mov = check_merge_compatibility(&vp9, Some(Path::new("C:/out/merged.mov")));
        assert_eq!(
            mov.errors,
            ["MOV cannot copy VP9 video.", "MOV cannot copy Opus audio."]
        );
    }

    #[test]
    fn audio_only_destinations_refuse_video_and_codecs_they_cannot_hold() {
        let video = [video_clip("C:/clips/a.mp4"), video_clip("C:/clips/b.mp4")];
        for (output, label) in [
            ("C:/out/merged.mp3", "MP3"),
            ("C:/out/merged.wav", "WAV"),
            ("C:/out/merged.flac", "FLAC"),
            ("C:/out/merged.opus", "Opus"),
            ("C:/out/merged.m4a", "M4A"),
        ] {
            let compat = check_merge_compatibility(&video, Some(Path::new(output)));
            assert!(!compat.ready, "{output}");
            assert_eq!(
                compat.errors,
                [format!("{label} is audio-only and cannot copy video.")]
            );
        }
        // M4A shares the MOV writer, whose edit list would hide a first clip's lead-in, so the only
        // refusal is that it holds no video.
        let mut trimmed = video[0].clone();
        trimmed.hidden_lead_in_frames = 23;
        let m4a = check_merge_compatibility(
            &[trimmed, video[1].clone()],
            Some(Path::new("C:/out/merged.m4a")),
        );
        assert_eq!(m4a.errors, ["M4A is audio-only and cannot copy video."]);

        let flac = [
            audio_clip("C:/audio/1.flac", "flac", Some(ContainerFormat::Flac)),
            audio_clip("C:/audio/2.flac", "flac", Some(ContainerFormat::Flac)),
        ];
        for (output, refusal) in [
            ("C:/out/merged.mp3", "MP3 cannot copy FLAC audio."),
            ("C:/out/merged.wav", "WAV cannot copy FLAC audio."),
            ("C:/out/merged.m4a", "M4A cannot copy FLAC audio."),
            (
                "C:/out/merged.webm",
                "WebM only supports Opus/Vorbis audio (found FLAC).",
            ),
        ] {
            let compat = check_merge_compatibility(&flac, Some(Path::new(output)));
            assert!(!compat.ready, "{output}");
            assert_eq!(compat.errors, [refusal]);
        }
        for output in [
            "C:/out/merged.flac",
            "C:/out/merged.mka",
            "C:/out/merged.mp4",
        ] {
            let compat = check_merge_compatibility(&flac, Some(Path::new(output)));
            assert!(compat.ready, "{output}: {:?}", compat.errors);
        }
    }

    #[test]
    fn a_shared_container_that_cannot_copy_its_clips_suggests_one_that_can() {
        let vp9_mp4 = [video_clip("C:/clips/a.mp4"), video_clip("C:/clips/b.mp4")].map(|clip| {
            MergeClipEntry {
                video_streams: vec![video("vp9")],
                ..clip
            }
        });
        let compat = check_merge_compatibility(&vp9_mp4, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
        assert!(compat.ready, "{:?}", compat.errors);

        let pcm_mp4 = [
            audio_clip("C:/audio/1.mp4", "pcm_s16le", Some(ContainerFormat::Mp4)),
            audio_clip("C:/audio/2.mp4", "pcm_s16le", Some(ContainerFormat::Mp4)),
        ];
        let compat = check_merge_compatibility(&pcm_mp4, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Wav);
        assert!(compat.ready, "{:?}", compat.errors);
    }

    #[test]
    fn rejects_mixed_video_and_audio_only_clips() {
        let v = video_clip("C:/clips/v.mp4");
        let a = audio_clip("C:/clips/a.m4a", "aac", Some(ContainerFormat::M4a));
        let compat = check_merge_compatibility(&[v, a], None);
        assert!(!compat.ready);
        assert!(!compat.errors.is_empty());
        assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
    }

    #[test]
    fn rejects_video_codec_resolution_rotation_and_audio_mismatches() {
        let base = video_clip("C:/clips/base.mp4");

        let mut diff_vcodec = video_clip("C:/clips/hevc.mp4");
        diff_vcodec.video_streams[0].codec = Some("hevc".to_owned());
        assert!(!check_merge_compatibility(&[base.clone(), diff_vcodec], None).ready);

        let mut diff_res = video_clip("C:/clips/720p.mp4");
        diff_res.video_streams[0].picture.width = 1280;
        diff_res.video_streams[0].picture.height = 720;
        assert!(!check_merge_compatibility(&[base.clone(), diff_res], None).ready);

        let mut diff_rot = video_clip("C:/clips/rot.mp4");
        diff_rot.video_streams[0].picture.rotation_deg = 90;
        assert!(!check_merge_compatibility(&[base.clone(), diff_rot], None).ready);

        let mut diff_acodec = video_clip("C:/clips/opus.mp4");
        diff_acodec.audio_streams[0].codec = Some("opus".to_owned());
        assert!(!check_merge_compatibility(&[base.clone(), diff_acodec], None).ready);

        let mut diff_sr = video_clip("C:/clips/44k.mp4");
        diff_sr.audio_streams[0].sample_rate = Some(44_100);
        assert!(!check_merge_compatibility(&[base.clone(), diff_sr], None).ready);

        let mut diff_ch = video_clip("C:/clips/mono.mp4");
        diff_ch.audio_streams[0].channels = Some(1);
        assert!(!check_merge_compatibility(&[base.clone(), diff_ch], None).ready);

        let mut silent = video_clip("C:/clips/silent.mp4");
        silent.audio_streams.clear();
        assert!(!check_merge_compatibility(&[base, silent.clone()], None).ready);

        let mut silent2 = silent.clone();
        silent2.path = PathBuf::from("C:/clips/silent2.mp4");
        assert!(check_merge_compatibility(&[silent, silent2], None).ready);
    }

    #[test]
    fn warns_only_when_fps_differs_by_more_than_one() {
        let a = video_clip("C:/clips/30fps.mp4");
        let mut near = video_clip("C:/clips/29fps.mp4");
        near.fps_approx = Some(29);
        let close = check_merge_compatibility(&[a.clone(), near], None);
        assert!(close.ready);
        assert!(close.warnings.is_empty());

        let mut fast = video_clip("C:/clips/60fps.mp4");
        fast.fps_approx = Some(60);
        let vfr = check_merge_compatibility(&[a, fast], None);
        assert!(vfr.ready);
        assert_eq!(
            vfr.warnings,
            vec!["Frame rates differ (30 fps vs 60 fps); output will be variable frame rate."]
        );
    }

    #[test]
    fn audio_only_merge_validates_audio_fields_and_suggests_container() {
        let a1 = audio_clip("C:/audio/1.flac", "flac", Some(ContainerFormat::Flac));
        let a2 = audio_clip("C:/audio/2.flac", "FLAC", Some(ContainerFormat::Flac));
        let ok = check_merge_compatibility(&[a1.clone(), a2], None);
        assert!(ok.ready);
        assert_eq!(ok.suggested_container, ContainerFormat::Flac);

        let m4a = audio_clip("C:/audio/1.m4a", "aac", Some(ContainerFormat::M4a));
        let mka = audio_clip("C:/audio/2.mka", "aac", Some(ContainerFormat::Mkv));
        let mixed_container = check_merge_compatibility(&[m4a, mka], None);
        assert!(mixed_container.ready);
        assert_eq!(mixed_container.suggested_container, ContainerFormat::M4a);

        let mut bad_sr = a1.clone();
        bad_sr.path = PathBuf::from("C:/audio/bad.flac");
        bad_sr.audio_streams[0].sample_rate = Some(44_100);
        assert!(!check_merge_compatibility(&[a1, bad_sr], None).ready);
    }

    #[test]
    fn mixed_video_containers_suggest_mkv() {
        let a = video_clip("C:/clips/1.mp4");
        let mut b = video_clip("C:/clips/2.mov");
        b.container = Some(ContainerFormat::Mov);
        let compat = check_merge_compatibility(&[a, b], None);
        assert!(compat.ready);
        assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
    }

    #[test]
    fn mixed_video_containers_with_mov_text_suggest_mp4() {
        let subs = |path: &str, container| MergeClipEntry {
            subtitle_codecs: vec!["mov_text".to_owned()],
            container: Some(container),
            ..video_clip(path)
        };
        let clips = [
            subs("C:/clips/1.mp4", ContainerFormat::Mp4),
            subs("C:/clips/2.mov", ContainerFormat::Mov),
        ];
        let compat = check_merge_compatibility(&clips, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Mp4);
        assert!(compat.ready, "{:?}", compat.errors);
    }

    #[test]
    fn mixed_video_containers_only_mov_copies_suggest_mov() {
        let clip = |path: &str, container| MergeClipEntry {
            video_streams: vec![video("prores")],
            audio_streams: vec![audio("pcm_s16le")],
            subtitle_codecs: vec!["mov_text".to_owned()],
            container: Some(container),
            ..video_clip(path)
        };
        let clips = [
            clip("C:/clips/1.mp4", ContainerFormat::Mp4),
            clip("C:/clips/2.mov", ContainerFormat::Mov),
        ];
        let compat = check_merge_compatibility(&clips, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Mov);
        assert!(compat.ready, "{:?}", compat.errors);
    }

    #[test]
    fn an_unknown_value_masks_no_mismatch_in_a_later_clip() {
        let clip = |path: &str, pixel_format: Option<&str>, bits: Option<u16>| {
            let mut clip = MergeClipEntry {
                audio_streams: vec![MergeAudioStream {
                    bits_per_sample: bits,
                    ..flac(16)
                }],
                container: Some(ContainerFormat::Mkv),
                ..video_clip(path)
            };
            clip.video_streams[0].picture.pixel_format = pixel_format.map(str::to_owned);
            clip
        };
        let unknown_first = [
            clip("C:/clips/1.mkv", None, None),
            clip("C:/clips/2.mkv", Some("yuv420p"), Some(16)),
            clip("C:/clips/3.mkv", Some("yuv444p"), Some(24)),
        ];
        let unknown_between = [
            clip("C:/clips/1.mkv", Some("yuv420p"), Some(16)),
            clip("C:/clips/2.mkv", None, None),
            clip("C:/clips/3.mkv", Some("yuv444p"), Some(24)),
        ];
        for clips in [unknown_first, unknown_between] {
            assert_eq!(
                check_merge_compatibility(&clips, None).errors,
                [
                    "Video pixel formats differ (yuv420p vs yuv444p).",
                    "Audio bit depths differ (16-bit vs 24-bit).",
                ]
            );
        }
        let all_known_once = [
            clip("C:/clips/1.mkv", None, None),
            clip("C:/clips/2.mkv", Some("yuv420p"), Some(16)),
            clip("C:/clips/3.mkv", Some("yuv420p"), Some(16)),
        ];
        assert!(check_merge_compatibility(&all_known_once, None).ready);
    }

    fn flac(bits: u16) -> MergeAudioStream {
        MergeAudioStream {
            codec: Some("flac".to_owned()),
            channels: Some(1),
            bits_per_sample: Some(bits),
            ..audio("flac")
        }
    }

    #[test]
    fn refuses_flac_bit_depths_that_differ_beside_video_or_alone_in_either_order() {
        let h264_flac = |path: &str, bits| MergeClipEntry {
            audio_streams: vec![flac(bits)],
            container: Some(ContainerFormat::Mkv),
            ..video_clip(path)
        };
        let (v16, v24) = (
            h264_flac("C:/clips/16.mkv", 16),
            h264_flac("C:/clips/24.mkv", 24),
        );
        for (order, refusal) in [
            ([&v16, &v24], "Audio bit depths differ (16-bit vs 24-bit)."),
            ([&v24, &v16], "Audio bit depths differ (24-bit vs 16-bit)."),
        ] {
            let clips = order.map(Clone::clone);
            for output in [None, Some(Path::new("C:/out/merged.mkv"))] {
                let compat = check_merge_compatibility(&clips, output);
                assert!(!compat.ready, "{output:?}");
                assert_eq!(compat.errors, [refusal]);
            }
        }
        assert!(check_merge_compatibility(&[v16.clone(), v16.clone()], None).ready);

        let alone = |bits| MergeClipEntry {
            audio_streams: vec![flac(bits)],
            ..audio_clip("C:/audio/a.flac", "flac", Some(ContainerFormat::Flac))
        };
        let compat = check_merge_compatibility(&[alone(16), alone(24)], None);
        assert_eq!(
            compat.errors,
            ["Audio bit depths differ (16-bit vs 24-bit)."]
        );
        assert!(check_merge_compatibility(&[alone(24), alone(24)], None).ready);
    }

    #[test]
    fn every_audio_track_must_match_and_fit_the_destination() {
        let vp9 = |path: &str| MergeClipEntry {
            video_streams: vec![video("vp9")],
            audio_streams: vec![audio("opus"), audio("aac")],
            container: Some(ContainerFormat::Mkv),
            ..video_clip(path)
        };
        let clips = [vp9("C:/clips/a.mkv"), vp9("C:/clips/b.mkv")];
        let webm = check_merge_compatibility(&clips, Some(Path::new("C:/out/merged.webm")));
        assert!(!webm.ready);
        assert_eq!(
            webm.errors,
            ["WebM only supports Opus/Vorbis audio (found AAC)."]
        );
        let suggested = check_merge_compatibility(&clips, None);
        assert_eq!(suggested.suggested_container, ContainerFormat::Mkv);
        assert!(suggested.ready, "{:?}", suggested.errors);
        // Two WebM clips holding that AAC track suggest MKV, not their own container.
        let webm_clips = clips.clone().map(|c| MergeClipEntry {
            container: Some(ContainerFormat::Webm),
            ..c
        });
        assert_eq!(suggest_merge_container(&webm_clips), ContainerFormat::Mkv);

        let one_track = MergeClipEntry {
            audio_streams: vec![audio("opus")],
            ..clips[1].clone()
        };
        let compat = check_merge_compatibility(&[clips[0].clone(), one_track.clone()], None);
        assert_eq!(compat.errors, ["Audio track counts differ (2 vs 1)."]);
        let compat = check_merge_compatibility(&[one_track, clips[0].clone()], None);
        assert_eq!(compat.errors, ["Audio track counts differ (1 vs 2)."]);

        let mut second_track = clips[1].clone();
        second_track.audio_streams[1] = MergeAudioStream {
            codec: Some("ac3".to_owned()),
            sample_rate: Some(44_100),
            channels: Some(6),
            bits_per_sample: None,
            sample_format: None,
        };
        let compat = check_merge_compatibility(&[clips[0].clone(), second_track], None);
        assert_eq!(
            compat.errors,
            [
                "Audio track 2 codecs differ (aac vs ac3).",
                "Audio track 2 sample rates differ (48000 Hz vs 44100 Hz).",
                "Audio track 2 channel counts differ (2 ch vs 6 ch).",
            ]
        );

        // Audio-only containers that hold one track refuse a second, and the suggestion moves on.
        let two_flac = |path: &str| MergeClipEntry {
            audio_streams: vec![flac(16), flac(16)],
            ..audio_clip(path, "flac", Some(ContainerFormat::Flac))
        };
        let pair = [two_flac("C:/audio/1.flac"), two_flac("C:/audio/2.flac")];
        for (output, label) in [
            ("C:/out/merged.flac", "FLAC"),
            ("C:/out/merged.opus", "Opus"),
            ("C:/out/merged.mp3", "MP3"),
            ("C:/out/merged.wav", "WAV"),
        ] {
            let compat = check_merge_compatibility(&pair, Some(Path::new(output)));
            assert!(!compat.ready, "{output}");
            assert!(
                compat
                    .errors
                    .contains(&format!("{label} supports 1 audio track (2 found).")),
                "{output}: {:?}",
                compat.errors
            );
        }
        let compat = check_merge_compatibility(&pair, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
        assert!(compat.ready, "{:?}", compat.errors);
    }

    #[test]
    fn subtitles_must_match_and_fit_the_destination() {
        let with_subs = |path: &str, container, subs: &[&str]| MergeClipEntry {
            subtitle_codecs: subs.iter().map(|s| (*s).to_owned()).collect(),
            container: Some(container),
            ..video_clip(path)
        };
        let mp4 = [
            with_subs("C:/clips/a.mp4", ContainerFormat::Mp4, &["mov_text"]),
            with_subs("C:/clips/b.mp4", ContainerFormat::Mp4, &["mov_text"]),
        ];
        assert!(check_merge_compatibility(&mp4, None).ready);
        let mkv = check_merge_compatibility(&mp4, Some(Path::new("C:/out/merged.mkv")));
        assert_eq!(mkv.errors, ["MKV cannot copy mov_text subtitles."]);

        let srt = [
            with_subs("C:/clips/a.mkv", ContainerFormat::Mkv, &["subrip", "ass"]),
            with_subs("C:/clips/b.mkv", ContainerFormat::Mkv, &["subrip", "ass"]),
        ];
        let compat = check_merge_compatibility(&srt, None);
        assert_eq!(compat.suggested_container, ContainerFormat::Mkv);
        assert!(compat.ready, "{:?}", compat.errors);
        for (output, refusal) in [
            ("C:/out/merged.mp4", "MP4 cannot copy SRT/ASS subtitles."),
            ("C:/out/merged.mov", "MOV cannot copy SRT/ASS subtitles."),
            ("C:/out/merged.webm", "WebM cannot copy SRT/ASS subtitles."),
        ] {
            let compat = check_merge_compatibility(&srt, Some(Path::new(output)));
            assert_eq!(
                compat.errors.last().map(String::as_str),
                Some(refusal),
                "{output}"
            );
        }

        let missing = with_subs("C:/clips/c.mkv", ContainerFormat::Mkv, &["subrip"]);
        let compat = check_merge_compatibility(&[srt[0].clone(), missing], None);
        assert_eq!(compat.errors, ["Subtitle track counts differ (2 vs 1)."]);
        let swapped = with_subs("C:/clips/d.mkv", ContainerFormat::Mkv, &["ass", "subrip"]);
        let compat = check_merge_compatibility(&[srt[0].clone(), swapped], None);
        assert_eq!(
            compat.errors,
            [
                "Subtitle track 1 codecs differ (subrip vs ass).",
                "Subtitle track 2 codecs differ (ass vs subrip).",
            ]
        );

        let audio_subs = |path: &str| MergeClipEntry {
            subtitle_codecs: vec!["subrip".to_owned()],
            ..audio_clip(path, "aac", Some(ContainerFormat::Mkv))
        };
        let compat = check_merge_compatibility(
            &[audio_subs("C:/a/1.mka"), audio_subs("C:/a/2.mka")],
            Some(Path::new("C:/out/merged.m4a")),
        );
        assert_eq!(compat.errors, ["M4A cannot store subtitles."]);
    }

    #[test]
    fn every_video_track_and_pixel_format_must_match() {
        let base = video_clip("C:/clips/base.mp4");
        let mut ten_bit = video_clip("C:/clips/10bit.mp4");
        ten_bit.video_streams[0].picture.pixel_format = Some("yuv420p10le".to_owned());
        let compat = check_merge_compatibility(&[base.clone(), ten_bit], None);
        assert_eq!(
            compat.errors,
            ["Video pixel formats differ (yuv420p vs yuv420p10le)."]
        );

        let two_pictures = |main: &str, extra: &str| MergeClipEntry {
            video_streams: vec![video(main), video(extra)],
            container: Some(ContainerFormat::Mkv),
            ..video_clip("C:/clips/two.mkv")
        };
        let mjpeg = two_pictures("h264", "mjpeg");
        assert!(
            check_merge_compatibility(&[mjpeg.clone(), two_pictures("H264", "MJPEG")], None).ready
        );
        let compat = check_merge_compatibility(&[mjpeg.clone(), two_pictures("h264", "png")], None);
        assert_eq!(
            compat.errors,
            ["Video track 2 codecs differ (mjpeg vs png)."]
        );
        let compat = check_merge_compatibility(&[mjpeg, base], None);
        assert!(
            compat
                .errors
                .contains(&"Video track counts differ (2 vs 1).".to_owned())
        );
        let opus = |c: MergeClipEntry| MergeClipEntry {
            audio_streams: vec![audio("opus")],
            ..c
        };
        let webm = check_merge_compatibility(
            &[two_pictures("vp9", "vp9"), two_pictures("vp9", "vp9")].map(opus),
            Some(Path::new("C:/out/merged.webm")),
        );
        assert!(webm.ready, "{:?}", webm.errors);
        let webm = check_merge_compatibility(
            &[two_pictures("vp9", "h264"), two_pictures("vp9", "h264")].map(opus),
            Some(Path::new("C:/out/merged.webm")),
        );
        assert_eq!(
            webm.errors,
            ["WebM only supports VP8/VP9/AV1 video (found H.264)."]
        );
    }

    #[test]
    fn every_video_track_must_match_in_size_pixel_format_and_rotation() {
        let track = |width, height, pixel_format: Option<&str>| MergeVideoStream {
            codec: Some("h264".to_owned()),
            picture: VideoPicture {
                width,
                height,
                pixel_format: pixel_format.map(str::to_owned),
                rotation_deg: 0,
            },
        };
        let clip = |path: &str, second| MergeClipEntry {
            video_streams: vec![track(320, 240, Some("yuv420p")), second],
            container: Some(ContainerFormat::Mkv),
            ..video_clip(path)
        };
        let first = clip("C:/clips/1.mkv", track(160, 96, Some("yuv420p")));
        let pair = |second| {
            check_merge_compatibility(&[first.clone(), clip("C:/clips/2.mkv", second)], None)
        };
        assert!(pair(track(160, 96, Some("yuv420p"))).ready);
        let mut turned = track(160, 96, Some("yuv420p"));
        turned.picture.rotation_deg = -270;
        for (second, refusal) in [
            (
                track(128, 96, Some("yuv420p")),
                "Video track 2 resolutions differ (160x96 vs 128x96).",
            ),
            (
                track(160, 96, Some("yuv444p")),
                "Video track 2 pixel formats differ (yuv420p vs yuv444p).",
            ),
            (turned, "Video track 2 rotations differ (0° vs 90°)."),
        ] {
            let compat = pair(second);
            assert!(!compat.ready);
            assert_eq!(compat.errors, [refusal]);
        }
        // A size or pixel format a probe left unknown is not compared, as FFmpeg's merge skips it.
        assert!(pair(track(0, 0, None)).ready);
    }

    /// FFmpeg's merge also compares the samples each audio track decodes to. Another depth or
    /// codec decodes to other samples too, and its refusal already says so.
    #[test]
    fn audio_tracks_must_decode_to_the_same_samples() {
        let clip = |path: &str, stream| MergeClipEntry {
            audio_streams: vec![stream],
            container: Some(ContainerFormat::Mkv),
            ..video_clip(path)
        };
        let decoded = |stream: MergeAudioStream, format: &str| MergeAudioStream {
            sample_format: Some(format.to_owned()),
            ..stream
        };
        for (a, b, refusal) in [
            (
                decoded(audio("aac"), "fltp"),
                decoded(audio("aac"), "s16p"),
                "Audio sample formats differ (fltp vs s16p).",
            ),
            (
                decoded(flac(16), "s16"),
                decoded(flac(24), "s32"),
                "Audio bit depths differ (16-bit vs 24-bit).",
            ),
            (
                decoded(audio("aac"), "fltp"),
                decoded(audio("opus"), "flt"),
                "Audio codecs differ (aac vs opus).",
            ),
        ] {
            let compat = check_merge_compatibility(
                &[clip("C:/clips/1.mkv", a), clip("C:/clips/2.mkv", b)],
                None,
            );
            assert_eq!(compat.errors, [refusal]);
        }
        let same = decoded(flac(24), "s32");
        let unknown = flac(24);
        for second in [same.clone(), unknown] {
            assert!(
                check_merge_compatibility(
                    &[
                        clip("C:/clips/1.mkv", same.clone()),
                        clip("C:/clips/2.mkv", second)
                    ],
                    None
                )
                .ready
            );
        }
    }

    #[test]
    fn from_streams_keeps_every_track_a_merge_copies() {
        use crate::time::{StreamIndex, Timebase};
        let stream = |index: u32, kind, codec: &str| StreamInfo {
            index: StreamIndex(index),
            kind,
            codec_name: codec.to_owned(),
            timebase: Timebase::new(1, 1000).unwrap(),
            sample_rate: None,
            channels: None,
            bits_per_sample: None,
            sample_format: None,
            picture: None,
            language: None,
            title: None,
            default_enabled: true,
            is_telemetry: false,
        };
        let hdr = VideoPicture {
            width: 3840,
            height: 2160,
            pixel_format: Some("yuv420p10le".to_owned()),
            rotation_deg: 90,
        };
        let streams = [
            stream(0, StreamKind::Video, "mjpeg"),
            StreamInfo {
                picture: Some(hdr.clone()),
                ..stream(1, StreamKind::Video, "hevc")
            },
            StreamInfo {
                sample_rate: Some(48_000),
                channels: Some(1),
                bits_per_sample: Some(24),
                sample_format: Some("s32".to_owned()),
                ..stream(2, StreamKind::Audio, "flac")
            },
            stream(3, StreamKind::Audio, "aac"),
            stream(4, StreamKind::Subtitle, "subrip"),
            // Cover art and telemetry, which a merge leaves out.
            stream(5, StreamKind::Data, "png"),
        ];
        let entry = MergeClipEntry::from_streams(PathBuf::from("C:/clips/take.MKV"), &streams);
        assert_eq!(
            entry.video_streams,
            [
                MergeVideoStream {
                    codec: Some("mjpeg".to_owned()),
                    picture: VideoPicture::default(),
                },
                MergeVideoStream {
                    codec: Some("hevc".to_owned()),
                    picture: hdr,
                },
            ]
        );
        assert_eq!(
            entry.audio_streams,
            [
                MergeAudioStream {
                    codec: Some("flac".to_owned()),
                    sample_rate: Some(48_000),
                    channels: Some(1),
                    bits_per_sample: Some(24),
                    sample_format: Some("s32".to_owned()),
                },
                MergeAudioStream {
                    codec: Some("aac".to_owned()),
                    ..MergeAudioStream::default()
                },
            ]
        );
        assert_eq!(entry.subtitle_codecs, ["subrip"]);
        assert_eq!(entry.container, Some(ContainerFormat::Mkv));

        let audio_only =
            MergeClipEntry::from_streams(PathBuf::from("C:/audio/a.flac"), &streams[2..3]);
        assert!(audio_only.video_streams.is_empty());
        assert!(merge_uses_lossless_flac_reencode(&[audio_only]));
    }

    #[test]
    fn only_a_lone_flac_track_merges_by_reencoding() {
        let lone = |path: &str, container| {
            let clip = audio_clip(path, "FLAC", Some(container));
            [clip.clone(), clip]
        };
        for clips in [
            lone("C:/a/1.flac", ContainerFormat::Flac),
            lone("C:/a/1.mka", ContainerFormat::Mkv),
            lone("C:/a/1.mp4", ContainerFormat::Mp4),
        ] {
            assert!(
                merge_uses_lossless_flac_reencode(&clips),
                "{:?}",
                clips[0].path
            );
        }

        let video_flac = MergeClipEntry {
            audio_streams: vec![flac(16)],
            ..video_clip("C:/clips/v.mkv")
        };
        let two_flac = MergeClipEntry {
            audio_streams: vec![flac(16), flac(16)],
            ..audio_clip("C:/a/2.mka", "flac", Some(ContainerFormat::Mkv))
        };
        let flac_subs = MergeClipEntry {
            subtitle_codecs: vec!["subrip".to_owned()],
            ..audio_clip("C:/a/3.mka", "flac", Some(ContainerFormat::Mkv))
        };
        for first in [
            video_flac,
            two_flac,
            flac_subs,
            video_clip("C:/clips/v.mp4"),
            audio_clip("C:/a/1.wav", "pcm_s16le", Some(ContainerFormat::Wav)),
            audio_clip("C:/a/1.opus", "opus", Some(ContainerFormat::Opus)),
            audio_clip("C:/a/1.m4a", "aac", Some(ContainerFormat::M4a)),
        ] {
            assert!(
                !merge_uses_lossless_flac_reencode(&[first.clone(), first.clone()]),
                "{:?}",
                first.path
            );
        }
        assert!(!merge_uses_lossless_flac_reencode(&[]));
    }

    #[test]
    fn suggested_merge_output_path_avoids_input_collisions_and_preserves_dots() {
        assert_eq!(
            suggested_merge_output_path(&[], ContainerFormat::Mp4, None,),
            None
        );

        let a = video_clip("C:/clips/2026.12.11.take.1.mp4");
        let b = video_clip("C:/clips/2026.12.11.take.2.mp4");
        assert_eq!(
            suggested_merge_output_path(&[a, b], ContainerFormat::Mkv, None,),
            Some(PathBuf::from("C:/clips/2026.12.11.take.1-merged.mkv"))
        );

        let c1 = video_clip("C:/clips/clip.mp4");
        let c2 = video_clip("C:/clips/clip-merged.mp4");
        let c3 = video_clip("C:/clips/clip-merged-2.mp4");
        assert_eq!(
            suggested_merge_output_path(&[c1.clone(), c2.clone()], ContainerFormat::Mp4, None,),
            Some(PathBuf::from("C:/clips/clip-merged-2.mp4"))
        );
        assert_eq!(
            suggested_merge_output_path(&[c1, c2, c3], ContainerFormat::Mp4, None,),
            Some(PathBuf::from("C:/clips/clip-merged-3.mp4"))
        );

        let elsewhere = video_clip("D:/renders/clip-merged.mp4");
        assert_eq!(
            suggested_merge_output_path(
                &[video_clip("C:/clips/clip.mp4"), elsewhere],
                ContainerFormat::Mp4,
                Some(Path::new("D:/renders")),
            ),
            Some(PathBuf::from("D:/renders/clip-merged-2.mp4"))
        );

        let rel = video_clip("solo.mp4");
        assert_eq!(
            suggested_merge_output_path(&[rel], ContainerFormat::Mp4, None,),
            Some(PathBuf::from("solo-merged.mp4"))
        );
    }
}

use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::task::JoinSet;

const SEGMENT_SECONDS: u64 = 45;
const TARGET_SAMPLE_RATE: u32 = 16_000;
const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;

pub(crate) fn format_timestamp(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let mins = total / 60;
    let secs = total % 60;
    format!("{mins:02}:{secs:02}")
}

#[allow(dead_code)]
pub(crate) fn plan_audio_segments(total_secs: u64, segment_secs: u64) -> Vec<(u64, u64)> {
    let step = segment_secs.max(10);
    let mut out = Vec::new();
    let mut start = 0u64;
    while start < total_secs {
        let end = (start + step).min(total_secs);
        out.push((start, end));
        start = end;
    }
    out
}

/// Pure-Rust WAV (PCM 16-bit/32-bit/float) -> 16kHz mono 16-bit PCM WAV segments.
pub(crate) fn decode_wav_to_16k_mono(wav_bytes: &[u8]) -> Result<Vec<i16>> {
    ensure!(
        wav_bytes.len() >= 44 && &wav_bytes[0..4] == b"RIFF" && &wav_bytes[8..12] == b"WAVE",
        "invalid_wav_header"
    );
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= wav_bytes.len() {
        let id = &wav_bytes[pos..pos + 4];
        let size = u32::from_le_bytes(wav_bytes[pos + 4..pos + 8].try_into()?) as usize;
        pos += 8;
        let end = pos.saturating_add(size).min(wav_bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_format = u16::from_le_bytes(wav_bytes[pos..pos + 2].try_into()?);
            channels = u16::from_le_bytes(wav_bytes[pos + 2..pos + 4].try_into()?);
            sample_rate = u32::from_le_bytes(wav_bytes[pos + 4..pos + 8].try_into()?);
            bits_per_sample = u16::from_le_bytes(wav_bytes[pos + 14..pos + 16].try_into()?);
        } else if id == b"data" {
            data_slice = Some(&wav_bytes[pos..end]);
            break;
        }
        pos = end + (size % 2);
    }

    let data = data_slice.context("missing_wav_data")?;
    ensure!(channels >= 1 && sample_rate >= 1_000, "unsupported_wav_format");

    let mut mono = Vec::new();
    let ch = channels as usize;
    match (audio_format, bits_per_sample) {
        (1, 16) => {
            let frame_bytes = ch * 2;
            for frame in data.chunks_exact(frame_bytes) {
                let mut acc = 0f32;
                for c in 0..ch {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as f32 / 32768.0;
                    acc += s;
                }
                mono.push(acc / ch as f32);
            }
        }
        (1, 32) => {
            let frame_bytes = ch * 4;
            for frame in data.chunks_exact(frame_bytes) {
                let mut acc = 0f32;
                for c in 0..ch {
                    let s = i32::from_le_bytes(frame[c * 4..c * 4 + 4].try_into()?) as f32
                        / 2_147_483_648.0;
                    acc += s;
                }
                mono.push(acc / ch as f32);
            }
        }
        (3, 32) => {
            let frame_bytes = ch * 4;
            for frame in data.chunks_exact(frame_bytes) {
                let mut acc = 0f32;
                for c in 0..ch {
                    let s = f32::from_le_bytes(frame[c * 4..c * 4 + 4].try_into()?);
                    acc += s;
                }
                mono.push(acc / ch as f32);
            }
        }
        _ => anyhow::bail!("unsupported_wav_encoding"),
    }

    ensure!(!mono.is_empty(), "empty_wav_audio");
    if sample_rate == TARGET_SAMPLE_RATE {
        return Ok(mono
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect());
    }

    let out_len = ((mono.len() as u64 * TARGET_SAMPLE_RATE as u64) / sample_rate as u64) as usize;
    let mut resampled = Vec::with_capacity(out_len.max(1));
    let ratio = sample_rate as f64 / TARGET_SAMPLE_RATE as f64;
    for i in 0..out_len.max(1) {
        let src_pos = i as f64 * ratio;
        let idx = (src_pos as usize).min(mono.len() - 1);
        let next = (idx + 1).min(mono.len() - 1);
        let frac = (src_pos - idx as f64) as f32;
        let sample = mono[idx] + (mono[next] - mono[idx]) * frac;
        resampled.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    Ok(resampled)
}

pub(crate) fn encode_16k_mono_wav(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // Mono
    out.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // BlockAlign
    out.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn write_wav_segments(samples: &[i16], seg_dir: &Path) -> Result<Vec<PathBuf>> {
    let chunk_samples = (TARGET_SAMPLE_RATE as usize) * (SEGMENT_SECONDS as usize);
    let mut paths = Vec::new();
    for (idx, chunk) in samples.chunks(chunk_samples).enumerate() {
        let seg_path = seg_dir.join(format!("seg_{idx:03}.wav"));
        std::fs::write(&seg_path, encode_16k_mono_wav(chunk))?;
        paths.push(seg_path);
    }
    Ok(paths)
}

#[cfg(any(windows, target_os = "macos"))]
fn find_bin(env_var: &str, names: &[&str]) -> Option<PathBuf> {
    if let Ok(custom) = std::env::var(env_var) {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let bin = home.join(".drj").join("bin");
        for name in names {
            let p = bin.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Runs OS-native offline OCR on image bytes without requiring any user permissions.
#[allow(dead_code)]
pub(crate) async fn ocr_image_bytes(bytes: &[u8], ext: &str) -> Result<String> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_MEDIA_BYTES,
        "invalid_media_size"
    );
    let dir = tempfile::tempdir()?;
    let img_path = dir.path().join(format!("input.{ext}"));
    tokio::fs::write(&img_path, bytes).await?;
    ocr_image_file(&img_path).await
}

#[allow(dead_code)]
pub(crate) async fn ocr_image_file(path: &Path) -> Result<String> {
    #[cfg(windows)]
    {
        let script = r#"
param([string]$ImgPath)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Media.Ocr, ContentType=WindowsRuntime]
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.IsGenericMethod })[0]
function Await($op, $type) {
    $m = $asTask.MakeGenericMethod($type)
    $t = $m.Invoke($null, @($op))
    $t.GetAwaiter().GetResult()
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync((Resolve-Path $ImgPath).Path)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (-not $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('en-US')) }
if (-not $engine) { throw 'ocr_engine_unavailable' }
$res = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
Write-Output $res.Text
"#;
        let mut cmd = tokio::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script, "-ImgPath"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags(0x0800_0000);
        let out = tokio::time::timeout(Duration::from_secs(15), cmd.output())
            .await
            .context("ocr_timeout")??;
        ensure!(out.status.success(), "ocr_failed");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        ensure!(!text.is_empty(), "ocr_empty");
        Ok(text)
    }
    #[cfg(target_os = "macos")]
    {
        let swift_code = r#"
import Foundation
import Vision
import ImageIO

let path = CommandLine.arguments[1]
let url = URL(fileURLWithPath: path)
guard let src = CGImageSourceCreateWithURL(url as CFURL, nil),
      let cgImg = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
    exit(1)
}
let req = VNRecognizeTextRequest()
req.recognitionLevel = .accurate
req.usesLanguageCorrection = true
let handler = VNImageRequestHandler(cgImage: cgImg, options: [:])
try handler.perform([req])
let lines = (req.results ?? []).compactMap { $0.topCandidates(1).first?.string }
print(lines.joined(separator: "\n"))
"#;
        let mut cmd = tokio::process::Command::new("swift");
        cmd.arg("-e")
            .arg(swift_code)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(20), cmd.output())
            .await
            .context("ocr_timeout")??;
        ensure!(out.status.success(), "ocr_failed");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        ensure!(!text.is_empty(), "ocr_empty");
        Ok(text)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
        anyhow::bail!("ocr_unavailable")
    }
}

async fn transcode_to_wav(input_path: &Path, wav_out: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = tokio::process::Command::new("afconvert");
        cmd.args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
            .arg(input_path)
            .arg(wav_out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_secs(30), cmd.status()).await
            && status.success()
        {
            return true;
        }
    }
    #[cfg(windows)]
    {
        let script = r#"
param([string]$InPath, [string]$OutPath)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Media.Transcoding.MediaTranscoder, Windows.Media.Transcoding, ContentType=WindowsRuntime]
$null = [Windows.Media.MediaProperties.MediaEncodingProfile, Windows.Media.MediaProperties, ContentType=WindowsRuntime]
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.IsGenericMethod })[0]
function Await($op, $type) {
    $m = $asTask.MakeGenericMethod($type)
    $t = $m.Invoke($null, @($op))
    $t.GetAwaiter().GetResult()
}
$src = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync((Resolve-Path $InPath).Path)) ([Windows.Storage.StorageFile])
$dstDir = Split-Path -Parent $OutPath
$dstName = Split-Path -Leaf $OutPath
$folder = Await ([Windows.Storage.StorageFolder]::GetFolderFromPathAsync((Resolve-Path $dstDir).Path)) ([Windows.Storage.StorageFolder])
$dst = Await ($folder.CreateFileAsync($dstName, [Windows.Storage.CreationCollisionOption]::ReplaceExisting)) ([Windows.Storage.StorageFile])
$profile = [Windows.Media.MediaProperties.MediaEncodingProfile]::CreateWav([Windows.Media.MediaProperties.AudioEncodingQuality]::Medium)
$transcoder = New-Object Windows.Media.Transcoding.MediaTranscoder
$prep = Await ($transcoder.PrepareFileTranscodeAsync($src, $dst, $profile)) ([Windows.Media.Transcoding.PrepareTranscodeResult])
if (-not $prep.CanTranscode) { throw 'cannot_transcode' }
$op = $prep.TranscodeAsync()
while ($op.Status -eq 'Started') { Start-Sleep -Milliseconds 100 }
if ($op.Status -ne 'Completed') { throw 'transcode_failed' }
"#;
        let mut cmd = tokio::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script, "-InPath"])
            .arg(input_path)
            .arg("-OutPath")
            .arg(wav_out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags(0x0800_0000);
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_secs(30), cmd.status()).await
            && status.success()
        {
            return true;
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(ffmpeg) = find_bin("DRJ_FFMPEG_BIN", &["ffmpeg.exe", "ffmpeg"]) {
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.arg("-y")
            .arg("-i")
            .arg(input_path)
            .args(["-acodec", "pcm_s16le", "-ar", "16000", "-ac", "1"])
            .arg(wav_out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_secs(30), cmd.status()).await
            && status.success()
        {
            return true;
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (input_path, wav_out);
    }
    false
}

/// Converts audio to 16kHz mono WAV using built-in Rust resampler (or OS-native
/// transcoder for compressed formats), splits into 45s segments, and transcribes
/// concurrently via OS-native file-stream ASR (no microphone permissions).
#[allow(dead_code)]
pub(crate) async fn transcribe_audio_bytes(bytes: &[u8], ext: &str) -> Result<String> {
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (bytes, ext);
        anyhow::bail!("asr_unavailable")
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_MEDIA_BYTES,
            "invalid_media_size"
        );
        let dir = tempfile::tempdir()?;
        let input_path = dir.path().join(format!("input.{ext}"));
        tokio::fs::write(&input_path, bytes).await?;

        let wav_bytes = if ext.eq_ignore_ascii_case("wav") {
            bytes.to_vec()
        } else {
            let wav_out = dir.path().join("converted.wav");
            ensure!(
                transcode_to_wav(&input_path, &wav_out).await,
                "audio_transcode_unavailable"
            );
            tokio::fs::read(&wav_out).await?
        };

        let samples_16k = decode_wav_to_16k_mono(&wav_bytes)?;
        let seg_dir = dir.path().join("segments");
        tokio::fs::create_dir_all(&seg_dir).await?;
        let segments = write_wav_segments(&samples_16k, &seg_dir)?;
        ensure!(!segments.is_empty(), "audio_segmentation_unavailable");

        let mut tasks = JoinSet::new();
        for (idx, seg) in segments.into_iter().enumerate() {
            tasks.spawn(async move {
                let text = transcribe_wav_segment(&seg).await?;
                Ok::<_, anyhow::Error>((idx, text))
            });
        }

        let mut ordered = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            if let Ok(Ok((idx, text))) = joined
                && !text.trim().is_empty()
            {
                ordered.push((idx, text));
            }
        }
        ordered.sort_by_key(|(idx, _)| *idx);
        ensure!(!ordered.is_empty(), "asr_empty");
        let formatted: Vec<String> = ordered
            .into_iter()
            .map(|(idx, text)| {
                let ts = format_timestamp((idx as u64 * SEGMENT_SECONDS) as f64);
                format!("[{ts}] {text}")
            })
            .collect();
        Ok(formatted.join("\n"))
    }
}

#[cfg(any(windows, target_os = "macos"))]
async fn transcribe_wav_segment(wav_path: &Path) -> Result<String> {
    #[cfg(windows)]
    {
        let script = r#"
param([string]$WavPath)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$engine = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$engine.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$engine.SetInputToWaveFile((Resolve-Path $WavPath).Path)
$parts = New-Object System.Collections.Generic.List[string]
try {
    while ($true) {
        $res = $engine.Recognize()
        if (-not $res) { break }
        if ($res.Text) { $parts.Add($res.Text) }
    }
} catch {}
$engine.Dispose()
Write-Output ($parts -join ' ')
"#;
        let mut cmd = tokio::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script, "-WavPath"])
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags(0x0800_0000);
        let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
            .await
            .context("asr_timeout")??;
        ensure!(out.status.success(), "asr_failed");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        ensure!(!text.is_empty(), "asr_empty");
        Ok(text)
    }
    #[cfg(target_os = "macos")]
    {
        let swift_code = r#"
import Foundation
import Speech

let path = CommandLine.arguments[1]
let url = URL(fileURLWithPath: path)
guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable else {
    exit(1)
}
let req = SFSpeechURLRecognitionRequest(url: url)
req.requiresOnDeviceRecognition = true
var done = false
var transcript = ""
recognizer.recognitionTask(with: req) { result, error in
    if let result = result {
        transcript = result.bestTranscription.formattedString
        if result.isFinal { done = true }
    }
    if error != nil {
        done = true
    }
}
let deadline = Date().addingTimeInterval(25)
while !done && Date() < deadline {
    RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.1))
}
print(transcript)
"#;
        let mut cmd = tokio::process::Command::new("swift");
        cmd.arg("-e")
            .arg(swift_code)
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
            .await
            .context("asr_timeout")??;
        ensure!(out.status.success(), "asr_failed");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        ensure!(!text.is_empty(), "asr_empty");
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_segment_planner_and_wav_16k_mono_resampling_work() -> Result<()> {
        assert_eq!(format_timestamp(0.0), "00:00");
        assert_eq!(format_timestamp(125.7), "02:05");
        assert_eq!(
            plan_audio_segments(100, 45),
            vec![(0, 45), (45, 90), (90, 100)]
        );

        // Build a synthetic 32kHz stereo 16-bit PCM WAV (0.5s = 16000 frames)
        let src_rate = 32_000u32;
        let frames = 16_000usize;
        let data_bytes = (frames * 4) as u32;
        let mut src_wav = Vec::with_capacity(44 + data_bytes as usize);
        src_wav.extend_from_slice(b"RIFF");
        src_wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        src_wav.extend_from_slice(b"WAVE");
        src_wav.extend_from_slice(b"fmt ");
        src_wav.extend_from_slice(&16u32.to_le_bytes());
        src_wav.extend_from_slice(&1u16.to_le_bytes());
        src_wav.extend_from_slice(&2u16.to_le_bytes());
        src_wav.extend_from_slice(&src_rate.to_le_bytes());
        src_wav.extend_from_slice(&(src_rate * 4).to_le_bytes());
        src_wav.extend_from_slice(&4u16.to_le_bytes());
        src_wav.extend_from_slice(&16u16.to_le_bytes());
        src_wav.extend_from_slice(b"data");
        src_wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let sample = ((i as f32 / 100.0).sin() * 16000.0) as i16;
            src_wav.extend_from_slice(&sample.to_le_bytes());
            src_wav.extend_from_slice(&sample.to_le_bytes());
        }

        let mono_16k = decode_wav_to_16k_mono(&src_wav)?;
        assert_eq!(mono_16k.len(), 8_000);
        let encoded = encode_16k_mono_wav(&mono_16k);
        assert_eq!(&encoded[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes(encoded[22..24].try_into()?), 1);
        assert_eq!(u32::from_le_bytes(encoded[24..28].try_into()?), 16_000);
        Ok(())
    }
}

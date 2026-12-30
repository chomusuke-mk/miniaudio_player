//! Comprehensive Metadata & Embedded Artwork Coverage Suite for All 27 Fixtures.
//!
//! Covers all 27 audio fixtures in `example/assets/music/` using relative paths via
//! [`common::FixtureResolver`], validating:
//! - Multi-image / cover-art extraction (count, MIME type, picture category, description, magic header, exact byte size)
//! - All 17 core metadata fields
//! - All 62 extended metadata fields (`RustExtendedMetadata`)
//! - Embedded chapters (`RustAudioChapter` count, titles, monotonic timestamps)
//! - `tag_formats` and `id3v2_version`
//! - Zero leaked standard/extended/bookkeeping keys into `custom_tags`
//! - Identical extraction fidelity across both Local File and Range-capable HTTP Streaming

mod common;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use common::FixtureResolver;
use miniaudio_player::api::types::{
    RustAnalysisConfig, RustAudioMetadata, RustId3v2Version, RustMimeType, RustPictureType,
};
use miniaudio_player::core::dual_source::AudioSourceCore;
use miniaudio_player::dsp::analysis::analyze_audio_source;

#[derive(Clone, Copy)]
struct ExpectedPic {
    pic_type: RustPictureType,
    mime: RustMimeType,
    desc: Option<&'static str>,
    byte_len: usize,
}

#[derive(Clone, Copy)]
struct ExtendedExpect {
    music_brainz_recording_id: Option<&'static str>,
    music_brainz_track_id: Option<&'static str>,
    music_brainz_release_id: Option<&'static str>,
    music_brainz_release_group_id: Option<&'static str>,
    music_brainz_artist_id: Option<&'static str>,
    music_brainz_release_artist_id: Option<&'static str>,
    music_brainz_work_id: Option<&'static str>,
    music_brainz_release_type: Option<&'static str>,
    acoust_id: Option<&'static str>,
    acoust_id_fingerprint: Option<&'static str>,
    isrc: Option<&'static str>,
    barcode: Option<&'static str>,
    catalog_number: Option<&'static str>,
    arranger: Option<&'static str>,
    conductor: Option<&'static str>,
    director: Option<&'static str>,
    engineer: Option<&'static str>,
    lyricist: Option<&'static str>,
    mix_dj: Option<&'static str>,
    mix_engineer: Option<&'static str>,
    performer: Option<&'static str>,
    producer: Option<&'static str>,
    publisher: Option<&'static str>,
    label: Option<&'static str>,
    remixer: Option<&'static str>,
    writer: Option<&'static str>,
    composer: Option<&'static str>,
    original_lyricist: Option<&'static str>,
    recording_date: Option<&'static str>,
    release_date: Option<&'static str>,
    original_release_date: Option<&'static str>,
    initial_key: Option<&'static str>,
    color: Option<&'static str>,
    mood: Option<&'static str>,
    audio_file_url: Option<&'static str>,
    audio_source_url: Option<&'static str>,
    commercial_information_url: Option<&'static str>,
    copyright_url: Option<&'static str>,
    track_artist_url: Option<&'static str>,
    radio_station_url: Option<&'static str>,
    payment_url: Option<&'static str>,
    publisher_url: Option<&'static str>,
    copyright_message: Option<&'static str>,
    license: Option<&'static str>,
    podcast_description: Option<&'static str>,
    podcast_series_category: Option<&'static str>,
    podcast_url: Option<&'static str>,
    podcast_global_unique_id: Option<&'static str>,
    podcast_keywords: Option<&'static str>,
    set_subtitle: Option<&'static str>,
    show_name: Option<&'static str>,
    content_group: Option<&'static str>,
    track_subtitle: Option<&'static str>,
    language: Option<&'static str>,
    script: Option<&'static str>,
    parental_advisory: Option<&'static str>,
    file_owner: Option<&'static str>,
    original_file_name: Option<&'static str>,
    original_media_type: Option<&'static str>,
    encoded_by: Option<&'static str>,
    encoder_software: Option<&'static str>,
    encoder_settings: Option<&'static str>,
}

struct TrackExpect {
    rel_path: &'static str,
    req_tag_fmt: &'static str,
    id3v2_version: Option<RustId3v2Version>,
    title: Option<&'static str>,
    track_artist: Option<&'static str>,
    album: Option<&'static str>,
    album_artist: Option<&'static str>,
    year: Option<u32>,
    genre: Option<&'static str>,
    track_number: Option<u32>,
    track_total: Option<u32>,
    disc_number: Option<u32>,
    disc_total: Option<u32>,
    lyrics: Option<&'static str>,
    comment: Option<&'static str>,
    bpm: Option<f32>,
    rg_tg: Option<&'static str>,
    rg_tp: Option<&'static str>,
    rg_ag: Option<&'static str>,
    rg_ap: Option<&'static str>,
    pictures: &'static [ExpectedPic],
    chapters: &'static [(&'static str, u64)],
    custom_tags: &'static [(&'static str, &'static str)],
    extended: ExtendedExpect,
}

const EXPECTATIONS_28: &[TrackExpect] = &[
    TrackExpect {
        rel_path: "01_Apex_Momentum.mp3",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Apex Momentum"),
        track_artist: Some("Elena Vance"),
        album: Some("Kinetic Landscapes"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Electronic"),
        track_number: Some(1),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("[00:04.00]Rise through electric haze\n[00:16.00]Pulse locks the midnight maze\n[00:32.00]Apex momentum never fades"),
        comment: Some("Royalty-free fixture 01_Apex_Momentum.mp3 generated for miniaudio_player"),
        bpm: Some(128.0),
        rg_tg: Some("-5.80 dB"),
        rg_tp: Some("1.071519"),
        rg_ag: Some("-5.80 dB"),
        rg_ap: Some("1.071519"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::Icon, mime: RustMimeType::Png, desc: Some("32x32 Icon"), byte_len: 1913 }, ExpectedPic { pic_type: RustPictureType::Leaflet, mime: RustMimeType::Webp, desc: Some("Leaflet Card"), byte_len: 18406 }, ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 47318 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("Back Cover"), byte_len: 85149 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 58924), ("Climax & Outro", 117849)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("64be8675-2edb-aa0a-3495-669ae8a98127"),
            music_brainz_track_id: Some("23c28144-87c7-801b-1a3a-d5d4149cf155"),
            music_brainz_release_id: Some("0494243a-b019-25ed-7a71-6cc5e619120a"),
            music_brainz_release_group_id: Some("0525f62f-66ec-7909-9190-e197dfaf2701"),
            music_brainz_artist_id: Some("96ee49a4-9c7e-0a66-e1ca-85e61b82a5c9"),
            music_brainz_release_artist_id: Some("a017c278-3d70-451b-af46-5d925e783b1a"),
            music_brainz_work_id: Some("04a6785e-a3c2-bdc2-fb56-0b0238683f28"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("71bdc0f0-0f43-9afd-fe33-953db3b12c82"),
            acoust_id_fingerprint: Some("AQADt64be86752edbaa0a3495669ae8a9_CC0_MINIAUDIO_01"),
            isrc: Some("ZZCHM2600001"),
            barcode: Some("000000000001"),
            catalog_number: Some("MAP-CAT-001"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Elena Vance"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Elena Vance (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Elena Vance"),
            composer: Some("Elena Vance"),
            original_lyricist: Some("Elena Vance"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("Am"),
            color: Some("Midnight Indigo"),
            mood: Some("Energetic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/01_Apex_Momentum.mp3"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #01 (mp3_vbr_max) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-01-mp3_vbr_max"),
            podcast_keywords: Some("audio, rust, flutter, mp3_vbr_max, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[MP3_VBR_MAX Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Apex_Momentum.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 01"),
        },
    },
    TrackExpect {
        rel_path: "02_Bailando_con_tu_recuerdo.opus",
        req_tag_fmt: "VorbisComments",
        id3v2_version: None,
        title: Some("Bailando con tu recuerdo"),
        track_artist: Some("Mateo Valdés"),
        album: Some("Noches de Brisa"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Latin Pop"),
        track_number: Some(2),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("[00:05.00]Bajo luces suaves vuelve tu voz\n[00:18.00]Bailando lento entre el reloj\n[00:35.00]Tu recuerdo marca el compás"),
        comment: Some("Royalty-free fixture 02_Bailando_con_tu_recuerdo.opus generated for miniaudio_player"),
        bpm: Some(102.0),
        rg_tg: Some("-6.50 dB"),
        rg_tp: Some("1.035142"),
        rg_ag: Some("-6.50 dB"),
        rg_ap: Some("1.035142"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 13583 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("Back Cover"), byte_len: 32643 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59752), ("Climax & Outro", 119505)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("3c5294fd-0558-5a37-c838-3c41855f8d92"),
            music_brainz_track_id: Some("c4bc39f2-8f2a-7d50-19be-22207090c9c0"),
            music_brainz_release_id: Some("b6adef45-c58e-4f70-e19c-3e7d59249c0a"),
            music_brainz_release_group_id: Some("a0d1f385-9696-07c5-39a7-6afe61bb67c8"),
            music_brainz_artist_id: Some("e2bea95e-b539-b7c3-a3c0-7075d6ed724c"),
            music_brainz_release_artist_id: Some("0845c485-e236-678a-cf60-f3957f05bd51"),
            music_brainz_work_id: Some("8b6dcf69-356a-8de0-0977-3b8f6259d9a0"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("ce15f408-f85f-94f5-870d-adeb1ab1c8c6"),
            acoust_id_fingerprint: Some("AQADt3c5294fd05585a37c8383c41855f_CC0_MINIAUDIO_02"),
            isrc: Some("ZZCHM2600002"),
            barcode: Some("000000000002"),
            catalog_number: Some("MAP-CAT-002"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Mateo Valdés"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Mateo Valdés (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Mateo Valdés"),
            composer: Some("Mateo Valdés"),
            original_lyricist: Some("Mateo Valdés"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Dm"),
            color: Some("Midnight Indigo"),
            mood: Some("Nostalgic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/02_Bailando_con_tu_recuerdo.opus"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #02 (opus) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-02-opus"),
            podcast_keywords: Some("audio, rust, flutter, opus, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[OPUS Reference Edition]"),
            language: Some("spa"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Bailando_con_tu_recuerdo.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 02"),
        },
    },
    TrackExpect {
        rel_path: "03_Before_The_Dawn_cbr_noxing.mp3",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Before The Dawn"),
        track_artist: Some("Clara Lindqvist"),
        album: Some("Radiant Horizons"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Progressive House"),
        track_number: Some(3),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Silent streets before the dawn, silver embers linger on."),
        comment: Some("Royalty-free fixture 03_Before_The_Dawn_cbr_noxing.mp3 generated for miniaudio_player"),
        bpm: Some(124.0),
        rg_tg: Some("-2.40 dB"),
        rg_tp: Some("0.988553"),
        rg_ag: Some("-2.40 dB"),
        rg_ap: Some("0.988553"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 30742 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59992), ("Climax & Outro", 119985)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("f3437084-1a37-5838-378c-db60c260a1bb"),
            music_brainz_track_id: Some("9d70ee8a-7c68-6e41-78e1-18a8960b5115"),
            music_brainz_release_id: Some("e3308ed6-dd6c-a96e-6f06-0485972f459f"),
            music_brainz_release_group_id: Some("b2e97400-545b-840d-1003-9175a9cbb9f8"),
            music_brainz_artist_id: Some("21ebbbe3-ba49-1d19-c411-6a03e616e0da"),
            music_brainz_release_artist_id: Some("75e65486-b873-a292-073f-832bce9adc45"),
            music_brainz_work_id: Some("65580ea8-141c-6e44-f6c0-2cb62164fdb3"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("1e451c6f-8850-a34f-25b7-602edeab2287"),
            acoust_id_fingerprint: Some("AQADtf34370841a375838378cdb60c260_CC0_MINIAUDIO_03"),
            isrc: Some("ZZCHM2600003"),
            barcode: Some("000000000003"),
            catalog_number: Some("MAP-CAT-003"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Clara Lindqvist"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Clara Lindqvist (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Clara Lindqvist"),
            composer: Some("Clara Lindqvist"),
            original_lyricist: Some("Clara Lindqvist"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("F#m"),
            color: Some("Midnight Indigo"),
            mood: Some("Uplifting"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/03_Before_The_Dawn_cbr_noxing.mp3"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #03 (mp3_cbr_mono_noxing) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-03-mp3_cbr_mono_noxing"),
            podcast_keywords: Some("audio, rust, flutter, mp3_cbr_mono_noxing, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[MP3_CBR_MONO_NOXING Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Before_The_Dawn.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 03"),
        },
    },
    TrackExpect {
        rel_path: "04_Belaya_Tishina.flac",
        req_tag_fmt: "VorbisComments",
        id3v2_version: None,
        title: Some("Белая тишина (Belaya Tishina)"),
        track_artist: Some("Dmitri Volkov"),
        album: Some("За краем веков"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2024),
        genre: Some("Russian Folk-Ballad"),
        track_number: Some(4),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Снег ложится на поля, спит под небом тишина."),
        comment: Some("Royalty-free fixture 04_Belaya_Tishina.flac generated for miniaudio_player"),
        bpm: Some(84.0),
        rg_tg: Some("-6.60 dB"),
        rg_tp: Some("0.977237"),
        rg_ag: Some("-6.60 dB"),
        rg_ap: Some("0.977237"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 35391 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("Back Cover"), byte_len: 79546 }, ExpectedPic { pic_type: RustPictureType::Leaflet, mime: RustMimeType::Webp, desc: Some("Leaflet WebP"), byte_len: 15800 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59613), ("Climax & Outro", 119226)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("3ad521f1-72e7-6e7d-b24f-442f7512fcb3"),
            music_brainz_track_id: Some("7e5ea7d9-f5ba-1e80-12e3-fbea0c62b1ee"),
            music_brainz_release_id: Some("640a8aa3-1f07-9c13-0efa-91491de3b88c"),
            music_brainz_release_group_id: Some("4c566554-487e-093f-6582-782aa4a239bb"),
            music_brainz_artist_id: Some("79007f71-1531-6d70-f0a8-37e16ca2379d"),
            music_brainz_release_artist_id: Some("7bacfa41-f9dd-0595-d44e-ac519e75d253"),
            music_brainz_work_id: Some("7b5c213b-a252-2280-5727-085880533413"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("2b426fab-ae86-2583-a447-0463ef10ab00"),
            acoust_id_fingerprint: Some("AQADt3ad521f172e76e7db24f442f7512_CC0_MINIAUDIO_04"),
            isrc: Some("ZZCHM2600004"),
            barcode: Some("000000000004"),
            catalog_number: Some("MAP-CAT-004"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Dmitri Volkov"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Dmitri Volkov (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Dmitri Volkov"),
            composer: Some("Dmitri Volkov"),
            original_lyricist: Some("Dmitri Volkov"),
            recording_date: Some("2024-05-15"),
            release_date: Some("2024-06-01"),
            original_release_date: Some("2024-04-10"),
            initial_key: Some("Cm"),
            color: Some("Midnight Indigo"),
            mood: Some("Serene"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/04_Belaya_Tishina.flac"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2024) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #04 (flac_24) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-04-flac_24"),
            podcast_keywords: Some("audio, rust, flutter, flac_24, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[FLAC_24 Reference Edition]"),
            language: Some("rus"),
            script: Some("Cyrl"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Belaya_Tishina.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 04"),
        },
    },
    TrackExpect {
        rel_path: "05_Burning_in_the_Electric_Light.ogg",
        req_tag_fmt: "VorbisComments",
        id3v2_version: None,
        title: Some("Burning in the Electric Light"),
        track_artist: Some("The Meridian Echo"),
        album: Some("After the Glare"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Alternative Rock"),
        track_number: Some(5),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("[00:08.00]Static hums beneath the wire\n[00:24.00]Burning bright in neon fire"),
        comment: Some("Royalty-free fixture 05_Burning_in_the_Electric_Light.ogg generated for miniaudio_player"),
        bpm: Some(136.0),
        rg_tg: Some("-6.40 dB"),
        rg_tp: Some("1.035142"),
        rg_ag: Some("-6.40 dB"),
        rg_ap: Some("1.035142"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 48065 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("Back Cover"), byte_len: 85110 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59551), ("Climax & Outro", 119102)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("a693532a-ad24-e9bc-ab20-6ae9fdd3cd2c"),
            music_brainz_track_id: Some("45a70069-f3e0-d54d-7b88-acf7224e0b0c"),
            music_brainz_release_id: Some("c0a026c2-2d25-59f1-0ef1-638b234fa97b"),
            music_brainz_release_group_id: Some("d01c057d-4c6c-7923-f006-aab8ffa6e2c7"),
            music_brainz_artist_id: Some("8a128748-25aa-ad28-96fa-9cc612c3ceb3"),
            music_brainz_release_artist_id: Some("1155e8ea-a811-2135-0453-13150b58b497"),
            music_brainz_work_id: Some("19412ae3-899f-7509-5568-208a7c441168"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("2b1d12fa-49d8-87f7-a3e8-98804794c5ba"),
            acoust_id_fingerprint: Some("AQADta693532aad24e9bcab206ae9fdd3_CC0_MINIAUDIO_05"),
            isrc: Some("ZZCHM2600005"),
            barcode: Some("000000000005"),
            catalog_number: Some("MAP-CAT-005"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("The Meridian Echo"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("The Meridian Echo (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("The Meridian Echo"),
            composer: Some("The Meridian Echo"),
            original_lyricist: Some("The Meridian Echo"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Em"),
            color: Some("Midnight Indigo"),
            mood: Some("Driving"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/05_Burning_in_the_Electric_Light.ogg"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #05 (ogg_vorbis) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-05-ogg_vorbis"),
            podcast_keywords: Some("audio, rust, flutter, ogg_vorbis, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[OGG_VORBIS Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Burning_in_the_Electric_Light.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 05"),
        },
    },
    TrackExpect {
        rel_path: "06_Calculated_Motion_aac.m4a",
        req_tag_fmt: "iTunes",
        id3v2_version: None,
        title: Some("Calculated Motion"),
        track_artist: Some("Kairo Tanaka"),
        album: Some("Active State"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Glitch Pop"),
        track_number: Some(6),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Every step computed clean, shifting light behind the screen."),
        comment: Some("Fixture 06_Calculated_Motion_aac.m4a (CC0)"),
        bpm: Some(118.0),
        rg_tg: Some("-5.20 dB"),
        rg_tp: Some("1.047129"),
        rg_ag: None,
        rg_ap: None,
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: None, byte_len: 50634 }, ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Png, desc: None, byte_len: 85457 }],
        chapters: &[("Intro & Theme", 0), ("Main Section", 59969), ("Outro", 119938)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("861c3e52-01e0-9dd3-c8fb-fe7e52d58cdc"),
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: Some("ZZCHM2600006"),
            barcode: Some("000000000006"),
            catalog_number: Some("MAP-CAT-006"),
            arranger: None,
            conductor: Some("Nadia Alverez"),
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: Some("Chomusuke Production"),
            publisher: None,
            label: Some("Chomusuke Open Records"),
            remixer: None,
            writer: None,
            composer: Some("Kairo Tanaka"),
            original_lyricist: None,
            recording_date: Some("2026-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("Gm"),
            color: None,
            mood: Some("Focused"),
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: None,
            podcast_description: Some("Copyright-free fixture #06 (m4a_aac) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-06-m4a_aac"),
            podcast_keywords: Some("audio, rust, flutter, m4a_aac, lossless-test"),
            set_subtitle: None,
            show_name: None,
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: Some("0"),
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "07_Fevered_Strings_alac.m4a",
        req_tag_fmt: "iTunes",
        id3v2_version: None,
        title: Some("Fevered Strings"),
        track_artist: Some("Aria Montgomery"),
        album: Some("The Kinetic Suite"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Symphonic House"),
        track_number: Some(7),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Velvet bows cut through the floor as brass awakens."),
        comment: Some("Fixture 07_Fevered_Strings_alac.m4a (CC0)"),
        bpm: Some(122.0),
        rg_tg: Some("-5.90 dB"),
        rg_tp: Some("1.023293"),
        rg_ag: None,
        rg_ap: None,
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: None, byte_len: 43617 }],
        chapters: &[("Intro & Theme", 0), ("Main Section", 58506), ("Outro", 117013)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("214772f7-9876-5865-afd4-6315d35e8767"),
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: Some("ZZCHM2600007"),
            barcode: Some("000000000007"),
            catalog_number: Some("MAP-CAT-007"),
            arranger: None,
            conductor: Some("Nadia Alverez"),
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: Some("Chomusuke Production"),
            publisher: None,
            label: Some("Chomusuke Open Records"),
            remixer: None,
            writer: None,
            composer: Some("Aria Montgomery"),
            original_lyricist: None,
            recording_date: Some("2025-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("Bm"),
            color: None,
            mood: Some("Dramatic"),
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: None,
            podcast_description: Some("Copyright-free fixture #07 (m4a_alac) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-07-m4a_alac"),
            podcast_keywords: Some("audio, rust, flutter, m4a_alac, lossless-test"),
            set_subtitle: None,
            show_name: None,
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: Some("0"),
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "08_Firelight_Promise_24bit_mono.wav",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Firelight Promise"),
        track_artist: Some("Nolan Reid"),
        album: Some("Midnight Solstice"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Progressive House"),
        track_number: Some(8),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Hold the ember till the morning rain."),
        comment: Some("Royalty-free fixture 08_Firelight_Promise_24bit_mono.wav generated for miniaudio_player"),
        bpm: Some(120.0),
        rg_tg: Some("-2.50 dB"),
        rg_tp: Some("1.000000"),
        rg_ag: Some("-2.50 dB"),
        rg_ap: Some("1.000000"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 24683 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59714), ("Climax & Outro", 119428)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("45ccaea9-1aa1-998a-86b1-c63b7e66cc91"),
            music_brainz_track_id: Some("402f1e7b-6df7-bfa9-f49a-dd500b252049"),
            music_brainz_release_id: Some("a141edb2-bb16-28d6-9e8f-b0f1f316d93f"),
            music_brainz_release_group_id: Some("541529b3-0efd-11d2-beb8-6dcc26e74646"),
            music_brainz_artist_id: Some("d6a800e8-193a-7fdb-db0d-6a49034f2cb7"),
            music_brainz_release_artist_id: Some("060b3786-b7ec-16c5-8a12-d5aa40c0375a"),
            music_brainz_work_id: Some("8fad814e-ebe2-4358-def9-87ba4e5f7b32"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("08d7ffe6-7826-2c9b-aff3-7d40196fbbfc"),
            acoust_id_fingerprint: Some("AQADt45ccaea91aa1998a86b1c63b7e66_CC0_MINIAUDIO_08"),
            isrc: Some("ZZCHM2600008"),
            barcode: Some("000000000008"),
            catalog_number: Some("MAP-CAT-008"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Nolan Reid"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Nolan Reid (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Nolan Reid"),
            composer: Some("Nolan Reid"),
            original_lyricist: Some("Nolan Reid"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("G"),
            color: Some("Midnight Indigo"),
            mood: Some("Warm"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/08_Firelight_Promise_24bit_mono.wav"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #08 (wav_24_mono) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-08-wav_24_mono"),
            podcast_keywords: Some("audio, rust, flutter, wav_24_mono, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[WAV_24_MONO Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Firelight_Promise.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 08"),
        },
    },
    TrackExpect {
        rel_path: "09_Flesh_and_Chrome.wv",
        req_tag_fmt: "APE",
        id3v2_version: None,
        title: Some("Flesh and Chrome"),
        track_artist: Some("Vespera 9"),
        album: Some("Velvet Machine"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Melodic Techno"),
        track_number: Some(9),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Alloy skin meets human pulse in silver haze."),
        comment: Some("Royalty-free fixture 09_Flesh_and_Chrome.wv generated for miniaudio_player"),
        bpm: Some(130.0),
        rg_tg: Some("-5.60 dB"),
        rg_tp: Some("1.000000"),
        rg_ag: Some("-5.60 dB"),
        rg_ap: Some("1.000000"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("cover.jpg"), byte_len: 26067 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("cover_back.png"), byte_len: 64424 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 60898), ("Climax & Outro", 121796)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("8e5ec00e-b91b-e9f0-f8ea-316f5693a44a"),
            music_brainz_track_id: Some("d5dc5b2c-d9e2-a5c8-04a6-b75019294fef"),
            music_brainz_release_id: Some("3e625cf1-dab8-3ac1-a2a2-b66b776483d3"),
            music_brainz_release_group_id: Some("f04adb76-8f7e-4d1b-91be-0cda437671ef"),
            music_brainz_artist_id: Some("5fe2757d-4c9d-635c-f035-90980fe66bc4"),
            music_brainz_release_artist_id: Some("828e5303-957c-2e81-f00c-c9821d8fdfbe"),
            music_brainz_work_id: Some("3645bb9d-0fd0-31fc-33fe-568ada8351fb"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("2cb76de6-64c5-045d-a487-19a70fc36f8f"),
            acoust_id_fingerprint: Some("AQADt8e5ec00eb91be9f0f8ea316f5693_CC0_MINIAUDIO_09"),
            isrc: Some("ZZCHM2600009"),
            barcode: Some("000000000009"),
            catalog_number: Some("MAP-CAT-009"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Vespera 9"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Vespera 9 (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Vespera 9"),
            composer: Some("Vespera 9"),
            original_lyricist: Some("Vespera 9"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("C#m"),
            color: Some("Midnight Indigo"),
            mood: Some("Industrial"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/09_Flesh_and_Chrome.wv"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #09 (wavpack) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-09-wavpack"),
            podcast_keywords: Some("audio, rust, flutter, wavpack, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[WAVPACK Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Flesh_and_Chrome.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 09"),
        },
    },
    TrackExpect {
        rel_path: "10_La_cicatriz_del_and\u{00e9}n.aac",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V3),
        title: Some("La cicatriz del andén"),
        track_artist: Some("Lucía Benítez"),
        album: Some("Viajeros del tiempo perdido"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2024),
        genre: Some("Theatrical Art-Rock"),
        track_number: Some(10),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Último tren sin equipaje en el andén gris."),
        comment: Some("Royalty-free fixture 10_La_cicatriz_del_andén.aac generated for miniaudio_player"),
        bpm: Some(96.0),
        rg_tg: Some("-6.70 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: Some("-6.70 dB"),
        rg_ap: Some("1.011579"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::Icon, mime: RustMimeType::Png, desc: Some("Compact Icon"), byte_len: 1640 }],
        chapters: &[],
        custom_tags: &[],
        extended: ExtendedExpect {
            music_brainz_recording_id: None,
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: None,
            barcode: None,
            catalog_number: None,
            arranger: None,
            conductor: None,
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: None,
            publisher: None,
            label: None,
            remixer: None,
            writer: None,
            composer: None,
            original_lyricist: None,
            recording_date: Some("2024-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: None,
            color: None,
            mood: None,
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: None,
            license: None,
            podcast_description: None,
            podcast_series_category: None,
            podcast_url: None,
            podcast_global_unique_id: None,
            podcast_keywords: None,
            set_subtitle: None,
            show_name: None,
            content_group: None,
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: None,
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: None,
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "11_Mar_de_cristal.mka",
        req_tag_fmt: "Matroska",
        id3v2_version: None,
        title: Some("Mar de cristal"),
        track_artist: Some("Camila Solís"),
        album: Some("Arquitectura de luz"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Melodic House"),
        track_number: Some(11),
        track_total: Some(29),
        disc_number: None,
        disc_total: None,
        lyrics: Some("Reflejos azules sobre el agua inmóvil."),
        comment: Some("Fixture 11_Mar_de_cristal.mka"),
        bpm: Some(121.0),
        rg_tg: Some("-6.00 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: None,
        rg_ap: None,
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("cover.jpg"), byte_len: 46785 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("cover_back.png"), byte_len: 73248 }],
        chapters: &[("Intro & Theme", 0), ("Main Section", 60310), ("Outro Fade", 120620)],
        custom_tags: &[],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("05c44591-5ada-2fe4-cd27-6bcd8c9e83fb"),
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: Some("ZZCHM2600011"),
            barcode: None,
            catalog_number: None,
            arranger: None,
            conductor: None,
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: None,
            publisher: Some("Chomusuke Open Audio Press"),
            label: None,
            remixer: None,
            writer: None,
            composer: Some("Camila Solís"),
            original_lyricist: None,
            recording_date: Some("2025-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("D"),
            color: None,
            mood: Some("Ethereal"),
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: None,
            podcast_description: None,
            podcast_series_category: None,
            podcast_url: None,
            podcast_global_unique_id: None,
            podcast_keywords: None,
            set_subtitle: None,
            show_name: None,
            content_group: None,
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: None,
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "12_Mi_m\u{00e1}s_bonita_coincidencia_24bit_stereo.wav",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Mi más bonita coincidencia"),
        track_artist: Some("Julián Cabrera"),
        album: Some("Cielo de Febrero"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Bachata"),
        track_number: Some(12),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Entre mil calles te volví a encontrar sin avisar."),
        comment: Some("Royalty-free fixture 12_Mi_más_bonita_coincidencia_24bit_stereo.wav generated for miniaudio_player"),
        bpm: Some(132.0),
        rg_tg: Some("-6.50 dB"),
        rg_tp: Some("1.035142"),
        rg_ag: Some("-6.50 dB"),
        rg_ap: Some("1.035142"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 32348 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 60480), ("Climax & Outro", 120960)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("bddb2dde-c564-06da-6625-4ace2be37d82"),
            music_brainz_track_id: Some("c9b6d625-e745-a74b-7762-cb69305fd26c"),
            music_brainz_release_id: Some("87373fbe-cc16-4727-295f-153ba94555b0"),
            music_brainz_release_group_id: Some("3703a480-ae54-cef2-4020-db6c61568c34"),
            music_brainz_artist_id: Some("b4a1741e-bb2d-f10f-3dd4-27a951ac3d98"),
            music_brainz_release_artist_id: Some("c5925d4c-85af-56da-be4b-d032261fa092"),
            music_brainz_work_id: Some("796f5668-3c65-e5c7-189f-2a0ddd5d3212"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("ffc011b7-da52-a5e9-cf44-040cefa9e1e9"),
            acoust_id_fingerprint: Some("AQADtbddb2ddec56406da66254ace2be3_CC0_MINIAUDIO_12"),
            isrc: Some("ZZCHM2600012"),
            barcode: Some("000000000012"),
            catalog_number: Some("MAP-CAT-012"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Julián Cabrera"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Julián Cabrera (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Julián Cabrera"),
            composer: Some("Julián Cabrera"),
            original_lyricist: Some("Julián Cabrera"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Bb"),
            color: Some("Midnight Indigo"),
            mood: Some("Romantic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/12_Mi_m%C3%A1s_bonita_coincidencia_24bit_stereo.wav"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #12 (wav_24_stereo) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-12-wav_24_stereo"),
            podcast_keywords: Some("audio, rust, flutter, wav_24_stereo, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[WAV_24_STEREO Reference Edition]"),
            language: Some("spa"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Mi_más_bonita_coincidencia.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 12"),
        },
    },
    TrackExpect {
        rel_path: "13_Overture_for_the_Floor.webm",
        req_tag_fmt: "Matroska",
        id3v2_version: None,
        title: Some("Overture for the Floor"),
        track_artist: Some("Studio Monochrome"),
        album: Some("Concrete Conservatory"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Melodic Progressive House"),
        track_number: Some(13),
        track_total: Some(29),
        disc_number: None,
        disc_total: None,
        lyrics: Some("Echoes rise from timber vaults."),
        comment: Some("Fixture 13_Overture_for_the_Floor.webm"),
        bpm: Some(125.0),
        rg_tg: Some("-5.80 dB"),
        rg_tp: Some("1.047129"),
        rg_ag: None,
        rg_ap: None,
        pictures: &[],
        chapters: &[],
        custom_tags: &[],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("61535de6-46af-efeb-265f-9f66228a1ced"),
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: Some("ZZCHM2600013"),
            barcode: None,
            catalog_number: None,
            arranger: None,
            conductor: None,
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: None,
            publisher: Some("Chomusuke Open Audio Press"),
            label: None,
            remixer: None,
            writer: None,
            composer: Some("Studio Monochrome"),
            original_lyricist: None,
            recording_date: Some("2026-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("F"),
            color: None,
            mood: Some("Atmospheric"),
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: None,
            podcast_description: None,
            podcast_series_category: None,
            podcast_url: None,
            podcast_global_unique_id: None,
            podcast_keywords: None,
            set_subtitle: None,
            show_name: None,
            content_group: None,
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: None,
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "14_Painting_the_Sky.mkv",
        req_tag_fmt: "Matroska",
        id3v2_version: None,
        title: Some("Painting the Sky"),
        track_artist: Some("Sora Takashi"),
        album: Some("Prism Flight"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Melodic Future Bass"),
        track_number: Some(14),
        track_total: Some(29),
        disc_number: None,
        disc_total: None,
        lyrics: Some("Brushstrokes of violet scatter over clouds."),
        comment: Some("Fixture 14_Painting_the_Sky.mkv"),
        bpm: Some(142.0),
        rg_tg: Some("-5.70 dB"),
        rg_tp: Some("1.059254"),
        rg_ag: None,
        rg_ap: None,
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("cover.jpg"), byte_len: 150802 }],
        chapters: &[("Intro & Theme", 0), ("Main Section", 59743), ("Outro Fade", 119486)],
        custom_tags: &[],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("c91cfd4e-9bcc-89c9-14c9-9a972aa6bc6a"),
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: Some("ZZCHM2600014"),
            barcode: None,
            catalog_number: None,
            arranger: None,
            conductor: None,
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: None,
            publisher: Some("Chomusuke Open Audio Press"),
            label: None,
            remixer: None,
            writer: None,
            composer: Some("Sora Takashi"),
            original_lyricist: None,
            recording_date: Some("2026-05-15"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("Ab"),
            color: None,
            mood: Some("Euphoric"),
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: None,
            podcast_description: None,
            podcast_series_category: None,
            podcast_url: None,
            podcast_global_unique_id: None,
            podcast_keywords: None,
            set_subtitle: None,
            show_name: None,
            content_group: None,
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: None,
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: None,
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "15_Resting_At_Your_Feet.mp2",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Resting At Your Feet"),
        track_artist: Some("Helena Novak"),
        album: Some("Cathedral Of Silence"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2024),
        genre: Some("Dark Art Pop"),
        track_number: Some(15),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Stone arches keep every whispered vow."),
        comment: Some("Royalty-free fixture 15_Resting_At_Your_Feet.mp2 generated for miniaudio_player"),
        bpm: Some(78.0),
        rg_tg: Some("-5.40 dB"),
        rg_tp: Some("1.000000"),
        rg_ag: Some("-5.40 dB"),
        rg_ap: Some("1.000000"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 29640 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 55101), ("Climax & Outro", 110202)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("248f8d0e-092f-8a67-e6df-ae820a3cd5b7"),
            music_brainz_track_id: Some("1abe211e-7c98-7531-3c19-dac8ba57c8b1"),
            music_brainz_release_id: Some("a5efabc6-5b5a-2843-5d30-462e5fe944a5"),
            music_brainz_release_group_id: Some("933d5640-f807-6e56-f57b-b1db684add64"),
            music_brainz_artist_id: Some("03a0e0e9-349b-dd18-8090-4713e758c7c2"),
            music_brainz_release_artist_id: Some("61424680-4c95-b99e-2606-9c289fc8010e"),
            music_brainz_work_id: Some("60577b47-03dc-5b8b-5c47-aef3b0cd9a30"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("09982e0d-0cf9-ab9c-9593-becde5b94d05"),
            acoust_id_fingerprint: Some("AQADt248f8d0e092f8a67e6dfae820a3c_CC0_MINIAUDIO_15"),
            isrc: Some("ZZCHM2600015"),
            barcode: Some("000000000015"),
            catalog_number: Some("MAP-CAT-015"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Helena Novak"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Helena Novak (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Helena Novak"),
            composer: Some("Helena Novak"),
            original_lyricist: Some("Helena Novak"),
            recording_date: Some("2024-05-15"),
            release_date: Some("2024-06-01"),
            original_release_date: Some("2024-04-10"),
            initial_key: Some("Eb"),
            color: Some("Midnight Indigo"),
            mood: Some("Solemn"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/15_Resting_At_Your_Feet.mp2"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2024) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #15 (mp2) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-15-mp2"),
            podcast_keywords: Some("audio, rust, flutter, mp2, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[MP2 Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Resting_At_Your_Feet.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 15"),
        },
    },
    TrackExpect {
        rel_path: "16_Ribbons_on_Anchors.oga",
        req_tag_fmt: "VorbisComments",
        id3v2_version: None,
        title: Some("Ribbons on Anchors"),
        track_artist: Some("Yuki Fujimoto"),
        album: Some("Glitter & Grit"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Kawaii Future Bass"),
        track_number: Some(16),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Silk knots trailing deep below azure tides."),
        comment: Some("Royalty-free fixture 16_Ribbons_on_Anchors.oga generated for miniaudio_player"),
        bpm: Some(150.0),
        rg_tg: Some("-6.10 dB"),
        rg_tp: Some("1.023293"),
        rg_ag: Some("-6.10 dB"),
        rg_ap: Some("1.023293"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 71415 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("Back Cover"), byte_len: 87211 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 56687), ("Climax & Outro", 113375)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("d514fb22-f26e-a685-1148-6dcedcb20ead"),
            music_brainz_track_id: Some("23c035b7-617a-ebae-f637-e0746336e9ad"),
            music_brainz_release_id: Some("b93cc850-f33e-a97b-7435-91e7f4d78f5a"),
            music_brainz_release_group_id: Some("f5b6759d-ad71-bd8b-ddde-4c9b7cd9d922"),
            music_brainz_artist_id: Some("d9249410-4285-8a43-3fb0-c8a372eb6c0d"),
            music_brainz_release_artist_id: Some("4775a3af-005f-6d92-27f3-204ef02415ee"),
            music_brainz_work_id: Some("77155d8e-f81c-1dd5-b123-f4c1b081eba7"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("52260dcf-7678-9e6c-ae34-dcd030dc69ba"),
            acoust_id_fingerprint: Some("AQADtd514fb22f26ea68511486dcedcb2_CC0_MINIAUDIO_16"),
            isrc: Some("ZZCHM2600016"),
            barcode: Some("000000000016"),
            catalog_number: Some("MAP-CAT-016"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Yuki Fujimoto"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Yuki Fujimoto (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Yuki Fujimoto"),
            composer: Some("Yuki Fujimoto"),
            original_lyricist: Some("Yuki Fujimoto"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("E"),
            color: Some("Midnight Indigo"),
            mood: Some("Playful"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/16_Ribbons_on_Anchors.oga"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #16 (oga_vorbis) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-16-oga_vorbis"),
            podcast_keywords: Some("audio, rust, flutter, oga_vorbis, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[OGA_VORBIS Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Ribbons_on_Anchors.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 16"),
        },
    },
    TrackExpect {
        rel_path: "17_Running_To_Meet_The_Sun.wav",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Running To Meet The Sun"),
        track_artist: Some("Caleb Mercer"),
        album: Some("Westbound Narratives"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2024),
        genre: Some("Modern Americana"),
        track_number: Some(17),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Dusty highways open golden before sunrise."),
        comment: Some("Royalty-free fixture 17_Running_To_Meet_The_Sun.wav generated for miniaudio_player"),
        bpm: Some(112.0),
        rg_tg: Some("-6.30 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: Some("-6.30 dB"),
        rg_ap: Some("1.011579"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 60035 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 51409), ("Climax & Outro", 102818)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("12577ae9-24cd-9b6a-d59b-07be510aa2a7"),
            music_brainz_track_id: Some("efd49491-050f-f71b-06ec-410262ca9e3e"),
            music_brainz_release_id: Some("acb585ea-c88f-0bd5-f896-d7a92299da74"),
            music_brainz_release_group_id: Some("17d1c63a-07c6-8b2f-54fc-2589c828b22f"),
            music_brainz_artist_id: Some("54e44fec-a253-5a9a-d922-84f535b4c951"),
            music_brainz_release_artist_id: Some("4714e704-471e-b685-bd3a-873ea04d294a"),
            music_brainz_work_id: Some("4423e905-71df-fa3b-7c79-9085f3b0456e"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("98c7e8a7-04f9-aa3a-6208-173ca4a2e0cb"),
            acoust_id_fingerprint: Some("AQADt12577ae924cd9b6ad59b07be510a_CC0_MINIAUDIO_17"),
            isrc: Some("ZZCHM2600017"),
            barcode: Some("000000000017"),
            catalog_number: Some("MAP-CAT-017"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Caleb Mercer"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Caleb Mercer (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Caleb Mercer"),
            composer: Some("Caleb Mercer"),
            original_lyricist: Some("Caleb Mercer"),
            recording_date: Some("2024-05-15"),
            release_date: Some("2024-06-01"),
            original_release_date: Some("2024-04-10"),
            initial_key: Some("C"),
            color: Some("Midnight Indigo"),
            mood: Some("Hopeful"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/17_Running_To_Meet_The_Sun.wav"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2024) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #17 (wav_16_stereo) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-17-wav_16_stereo"),
            podcast_keywords: Some("audio, rust, flutter, wav_16_stereo, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[WAV_16_STEREO Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Running_To_Meet_The_Sun.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 17"),
        },
    },
    TrackExpect {
        rel_path: "18_Running_With_Daylight.aif",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Running With Daylight"),
        track_artist: Some("Noah Lind"),
        album: Some("Calculated Motion"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Electro House"),
        track_number: Some(18),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Chasing shadows off asphalt lanes."),
        comment: Some("Royalty-free fixture 18_Running_With_Daylight.aif generated for miniaudio_player"),
        bpm: Some(128.0),
        rg_tg: Some("-5.40 dB"),
        rg_tp: Some("1.059254"),
        rg_ag: Some("-5.40 dB"),
        rg_ap: Some("1.059254"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 41419 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 57430), ("Climax & Outro", 114861)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("59c3ecce-9bd6-aa63-7c1a-b3fc22d0fd13"),
            music_brainz_track_id: Some("2d7fc6a3-3410-23e9-1f90-03534abad514"),
            music_brainz_release_id: Some("e8c11081-805a-1c5c-0f4c-97e7fd7ea57a"),
            music_brainz_release_group_id: Some("c145d2d9-3f17-505f-ed40-9f6eb1b8a38a"),
            music_brainz_artist_id: Some("cdf63297-ab7c-23a3-9a95-b81babf7225f"),
            music_brainz_release_artist_id: Some("837988b6-1455-8d1b-ace4-b36a296ff985"),
            music_brainz_work_id: Some("e7d6256a-271d-0567-1acd-017731c805e4"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("23a1ab91-6219-d4ae-470b-c3281dc53ef7"),
            acoust_id_fingerprint: Some("AQADt59c3ecce9bd6aa637c1ab3fc22d0_CC0_MINIAUDIO_18"),
            isrc: Some("ZZCHM2600018"),
            barcode: Some("000000000018"),
            catalog_number: Some("MAP-CAT-018"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Noah Lind"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Noah Lind (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Noah Lind"),
            composer: Some("Noah Lind"),
            original_lyricist: Some("Noah Lind"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Gm"),
            color: Some("Midnight Indigo"),
            mood: Some("Kinetic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/18_Running_With_Daylight.aif"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #18 (aif) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-18-aif"),
            podcast_keywords: Some("audio, rust, flutter, aif, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[AIF Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Running_With_Daylight.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 18"),
        },
    },
    TrackExpect {
        rel_path: "19_Spin_Me_In_The_Dark.rf64",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Spin Me In The Dark"),
        track_artist: Some("Mireia Costa"),
        album: Some("The Midnight Ballroom"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Melodic House"),
        track_number: Some(19),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Mirrorballs turning slow across velvet walls."),
        comment: Some("Royalty-free fixture 19_Spin_Me_In_The_Dark.rf64 generated for miniaudio_player"),
        bpm: Some(122.0),
        rg_tg: Some("-5.70 dB"),
        rg_tp: Some("1.023293"),
        rg_ag: Some("-5.70 dB"),
        rg_ap: Some("1.023293"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 42609 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 60395), ("Climax & Outro", 120790)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("2ad54590-6f80-a4ed-064e-38a322d373c1"),
            music_brainz_track_id: Some("cd8cba07-efc5-81bf-6064-a7803e45b750"),
            music_brainz_release_id: Some("63a8eed2-8cf7-eb25-d6ce-20b69b30ce2f"),
            music_brainz_release_group_id: Some("92a6ea64-9a1d-845d-4d9b-937f3ecf0488"),
            music_brainz_artist_id: Some("4810bfb6-3636-c5c2-0816-0bd9aeac3e6f"),
            music_brainz_release_artist_id: Some("02bbd5d6-ee7b-d144-6791-ff0400ef479e"),
            music_brainz_work_id: Some("37ff692e-d68b-f0a1-5a54-f4338b1c45c5"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("0826a5f6-f655-abab-38de-49033497b264"),
            acoust_id_fingerprint: Some("AQADt2ad545906f80a4ed064e38a322d3_CC0_MINIAUDIO_19"),
            isrc: Some("ZZCHM2600019"),
            barcode: Some("000000000019"),
            catalog_number: Some("MAP-CAT-019"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Mireia Costa"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Mireia Costa (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Mireia Costa"),
            composer: Some("Mireia Costa"),
            original_lyricist: Some("Mireia Costa"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Bm"),
            color: Some("Midnight Indigo"),
            mood: Some("Hypnotic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/19_Spin_Me_In_The_Dark.rf64"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #19 (rf64) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-19-rf64"),
            podcast_keywords: Some("audio, rust, flutter, rf64, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[RF64 Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Spin_Me_In_The_Dark.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 19"),
        },
    },
    TrackExpect {
        rel_path: "20_Swallowing_This_Glitter_Pill.w64",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Swallowing This Glitter Pill"),
        track_artist: Some("Koko Arakawa"),
        album: Some("Curated Facades"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Kawaii Future Bass"),
        track_number: Some(20),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Sugar glass shimmers in synthlight."),
        comment: Some("Royalty-free fixture 20_Swallowing_This_Glitter_Pill.w64 generated for miniaudio_player"),
        bpm: Some(148.0),
        rg_tg: Some("-5.60 dB"),
        rg_tp: Some("1.059254"),
        rg_ag: Some("-5.60 dB"),
        rg_ap: Some("1.059254"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 42531 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 52964), ("Climax & Outro", 105929)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("5bb41543-3643-f5e1-d92b-699bc3c3fe69"),
            music_brainz_track_id: Some("0b0c671c-f329-4c27-5997-cff59eb32f27"),
            music_brainz_release_id: Some("c74bf077-1996-02fc-4dc8-3a20251589ce"),
            music_brainz_release_group_id: Some("6d80823f-060f-0d91-7b49-16c8c43e9b7d"),
            music_brainz_artist_id: Some("02ed245f-6ee0-1cab-a4c2-fea199d787e8"),
            music_brainz_release_artist_id: Some("8328a7a7-279d-fcad-3b65-148e5d70460c"),
            music_brainz_work_id: Some("decd3ab3-d73d-e256-ceb7-0436e8328f61"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("c8bfda88-512a-654b-33e2-e848a37e196e"),
            acoust_id_fingerprint: Some("AQADt5bb415433643f5e1d92b699bc3c3_CC0_MINIAUDIO_20"),
            isrc: Some("ZZCHM2600020"),
            barcode: Some("000000000020"),
            catalog_number: Some("MAP-CAT-020"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Koko Arakawa"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Koko Arakawa (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Koko Arakawa"),
            composer: Some("Koko Arakawa"),
            original_lyricist: Some("Koko Arakawa"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("Db"),
            color: Some("Midnight Indigo"),
            mood: Some("Bright"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/20_Swallowing_This_Glitter_Pill.w64"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #20 (w64) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-20-w64"),
            podcast_keywords: Some("audio, rust, flutter, w64, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[W64 Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Swallowing_This_Glitter_Pill.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 20"),
        },
    },
    TrackExpect {
        rel_path: "21_The_Great_Equalizer.bwf",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("The Great Equalizer"),
        track_artist: Some("Victor Kestrel"),
        album: Some("Broadcast Masters"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Synthwave"),
        track_number: Some(21),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Balanced faders across the open frequency."),
        comment: Some("Royalty-free fixture 21_The_Great_Equalizer.bwf generated for miniaudio_player"),
        bpm: Some(116.0),
        rg_tg: Some("-6.20 dB"),
        rg_tp: Some("1.047129"),
        rg_ag: Some("-6.20 dB"),
        rg_ap: Some("1.047129"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 13889 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 53514), ("Climax & Outro", 107028)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("96f452d4-534b-1f94-909e-f0fb5bdcd0af"),
            music_brainz_track_id: Some("fa622067-222e-73cd-1a9a-b01c5c55ba2f"),
            music_brainz_release_id: Some("2d35bc20-7041-e084-c85c-784adaef06a2"),
            music_brainz_release_group_id: Some("c4b10494-50e4-8be1-2516-dbdf1de90b11"),
            music_brainz_artist_id: Some("4e8d37ec-d98c-685c-c68d-427eaf833e79"),
            music_brainz_release_artist_id: Some("a7b178da-297c-d33e-7392-c88312e77bca"),
            music_brainz_work_id: Some("ffcedee5-d353-bc38-e2f6-3e699f8ef4d0"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("ec2be29c-cf1a-536a-16fc-fe9c622c353a"),
            acoust_id_fingerprint: Some("AQADt96f452d4534b1f94909ef0fb5bdc_CC0_MINIAUDIO_21"),
            isrc: Some("ZZCHM2600021"),
            barcode: Some("000000000021"),
            catalog_number: Some("MAP-CAT-021"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Victor Kestrel"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Victor Kestrel (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Victor Kestrel"),
            composer: Some("Victor Kestrel"),
            original_lyricist: Some("Victor Kestrel"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Dm"),
            color: Some("Midnight Indigo"),
            mood: Some("Bold"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/21_The_Great_Equalizer.bwf"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #21 (bwf) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-21-bwf"),
            podcast_keywords: Some("audio, rust, flutter, bwf, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[BWF Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("The_Great_Equalizer.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 21"),
        },
    },
    TrackExpect {
        rel_path: "22_The_Midnight_Pursuit.rifx",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("The Midnight Pursuit"),
        track_artist: Some("Clara Rostova"),
        album: Some("Bravura Nocturnes"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2023),
        genre: Some("Romantic Classical"),
        track_number: Some(22),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Nocturnal strings sprint under moonlit arches."),
        comment: Some("Royalty-free fixture 22_The_Midnight_Pursuit.rifx generated for miniaudio_player"),
        bpm: Some(94.0),
        rg_tg: Some("-7.00 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: Some("-7.00 dB"),
        rg_ap: Some("1.011579"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 66358 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 58568), ("Climax & Outro", 117136)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("25f96542-9a31-a3a7-8889-d6bffae8783b"),
            music_brainz_track_id: Some("21f01be7-136f-204c-a427-6e340962df80"),
            music_brainz_release_id: Some("b75d912d-6e0f-d73b-da61-affb58af1a4d"),
            music_brainz_release_group_id: Some("4b546ec0-8f6b-10f8-c323-30cac094e217"),
            music_brainz_artist_id: Some("117d984b-ba42-c89b-1910-c73caa860b19"),
            music_brainz_release_artist_id: Some("0ef6ee9d-e874-3da5-081b-4c0fb673077f"),
            music_brainz_work_id: Some("dcd2b8de-2378-dbca-e3a7-44c009337c79"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("664475b0-415e-cfbc-0738-89b6ed91d0dd"),
            acoust_id_fingerprint: Some("AQADt25f965429a31a3a78889d6bffae8_CC0_MINIAUDIO_22"),
            isrc: Some("ZZCHM2600022"),
            barcode: Some("000000000022"),
            catalog_number: Some("MAP-CAT-022"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Clara Rostova"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Clara Rostova (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Clara Rostova"),
            composer: Some("Clara Rostova"),
            original_lyricist: Some("Clara Rostova"),
            recording_date: Some("2023-05-15"),
            release_date: Some("2023-06-01"),
            original_release_date: Some("2023-04-10"),
            initial_key: Some("Cm"),
            color: Some("Midnight Indigo"),
            mood: Some("Intense"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/22_The_Midnight_Pursuit.rifx"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2023) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #22 (rifx) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-22-rifx"),
            podcast_keywords: Some("audio, rust, flutter, rifx, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[RIFX Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("The_Midnight_Pursuit.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 22"),
        },
    },
    TrackExpect {
        rel_path: "23_Tracing_Lines.aifc",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Tracing Lines"),
        track_artist: Some("Owen Gallagher"),
        album: Some("Midnight Horizon"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Melodic House"),
        track_number: Some(23),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Drawing constellations on foggy glass."),
        comment: Some("Royalty-free fixture 23_Tracing_Lines.aifc generated for miniaudio_player"),
        bpm: Some(123.0),
        rg_tg: Some("-6.40 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: Some("-6.40 dB"),
        rg_ap: Some("1.011579"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 27104 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59690), ("Climax & Outro", 119381)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("298a6810-5a46-6481-3839-a6ed1e1a6d29"),
            music_brainz_track_id: Some("e261a52a-5227-306d-4f14-5e3bba13af9c"),
            music_brainz_release_id: Some("b3050e27-6cc8-f6e1-26df-5a67ca5670be"),
            music_brainz_release_group_id: Some("26d1371a-b97e-ee73-aa19-12be1cdb0e15"),
            music_brainz_artist_id: Some("6b10e416-c23a-71d4-85b6-76920631ca5e"),
            music_brainz_release_artist_id: Some("2b35f9fe-0861-0bcb-3f54-1dd2617b23d2"),
            music_brainz_work_id: Some("709387c8-7195-2387-5f0c-0b2221cb43c8"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("66b4d1f8-9f0c-31db-2027-496c3db988ef"),
            acoust_id_fingerprint: Some("AQADt298a68105a4664813839a6ed1e1a_CC0_MINIAUDIO_23"),
            isrc: Some("ZZCHM2600023"),
            barcode: Some("000000000023"),
            catalog_number: Some("MAP-CAT-023"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Owen Gallagher"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Owen Gallagher (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Owen Gallagher"),
            composer: Some("Owen Gallagher"),
            original_lyricist: Some("Owen Gallagher"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("Em"),
            color: Some("Midnight Indigo"),
            mood: Some("Reflective"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/23_Tracing_Lines.aifc"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #23 (aifc) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-23-aifc"),
            podcast_keywords: Some("audio, rust, flutter, aifc, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[AIFC Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Tracing_Lines.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 23"),
        },
    },
    TrackExpect {
        rel_path: "24_Tracks_Into_The_Dawn.aiff",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Tracks Into The Dawn"),
        track_artist: Some("Rafael Ortega"),
        album: Some("Horizon Velocity"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Melodic Progressive House"),
        track_number: Some(24),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Steel rails gleam in first violet light."),
        comment: Some("Royalty-free fixture 24_Tracks_Into_The_Dawn.aiff generated for miniaudio_player"),
        bpm: Some(126.0),
        rg_tg: Some("-6.10 dB"),
        rg_tp: Some("1.011579"),
        rg_ag: Some("-6.10 dB"),
        rg_ap: Some("1.011579"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 55462 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 60983), ("Climax & Outro", 121966)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("9cbdc9eb-9d44-7060-92ef-f3fc023211af"),
            music_brainz_track_id: Some("5fe8bdf9-16a9-4747-213f-636b75c170af"),
            music_brainz_release_id: Some("2ff61ae3-2352-1a8f-1793-9871d48d2329"),
            music_brainz_release_group_id: Some("a8bd00a2-ae31-7cb0-cf69-cfd75ddcdc9c"),
            music_brainz_artist_id: Some("03318143-ef7d-94c9-a661-9e5cd5192329"),
            music_brainz_release_artist_id: Some("4f3651bd-89d2-26ad-d020-42c14e798e29"),
            music_brainz_work_id: Some("fe92bbfa-1af1-feee-5b78-6544f98f2b9d"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("ce44db8e-aca1-8e5c-a6bd-1005cd15d7f6"),
            acoust_id_fingerprint: Some("AQADt9cbdc9eb9d44706092eff3fc0232_CC0_MINIAUDIO_24"),
            isrc: Some("ZZCHM2600024"),
            barcode: Some("000000000024"),
            catalog_number: Some("MAP-CAT-024"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Rafael Ortega"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Rafael Ortega (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Rafael Ortega"),
            composer: Some("Rafael Ortega"),
            original_lyricist: Some("Rafael Ortega"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("Am"),
            color: Some("Midnight Indigo"),
            mood: Some("Driving"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/24_Tracks_Into_The_Dawn.aiff"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #24 (aiff) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-24-aiff"),
            podcast_keywords: Some("audio, rust, flutter, aiff, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[AIFF Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Tracks_Into_The_Dawn.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 24"),
        },
    },
    TrackExpect {
        rel_path: "25_Velocity_of_One.ape",
        req_tag_fmt: "APE",
        id3v2_version: None,
        title: Some("Velocity of One"),
        track_artist: Some("Lucas Moreau"),
        album: Some("Radiant Motion"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2025),
        genre: Some("Melodic Electro House"),
        track_number: Some(25),
        track_total: Some(29),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("Single trajectory past acoustic barriers."),
        comment: Some("Royalty-free fixture 25_Velocity_of_One.ape generated for miniaudio_player"),
        bpm: Some(128.0),
        rg_tg: Some("-6.10 dB"),
        rg_tp: Some("1.083927"),
        rg_ag: Some("-6.10 dB"),
        rg_ap: Some("1.083927"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("cover.jpg"), byte_len: 44378 }, ExpectedPic { pic_type: RustPictureType::CoverBack, mime: RustMimeType::Png, desc: Some("cover_back.png"), byte_len: 88980 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 60426), ("Climax & Outro", 120852)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("a17ce130-b03a-bb33-0638-8fb07d1db575"),
            music_brainz_track_id: Some("6d801e85-cbd7-9104-5a21-759bc17b7d31"),
            music_brainz_release_id: Some("a9c09703-ca10-559b-117c-2749356b7913"),
            music_brainz_release_group_id: Some("8b0662c4-886e-def8-d1b3-0993a9fefd9f"),
            music_brainz_artist_id: Some("1aa1c146-f78a-38ca-90ac-4dcc45591548"),
            music_brainz_release_artist_id: Some("6b3f5da7-b4bc-ac55-85ae-62bdd3294424"),
            music_brainz_work_id: Some("d9e53923-b3c8-40ac-cf6a-8bfb2cca15b7"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("26b2a0ab-e85e-edba-4c08-351a1d7e76c9"),
            acoust_id_fingerprint: Some("AQADta17ce130b03abb3306388fb07d1d_CC0_MINIAUDIO_25"),
            isrc: Some("ZZCHM2600025"),
            barcode: Some("000000000025"),
            catalog_number: Some("MAP-CAT-025"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Lucas Moreau"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Lucas Moreau (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Lucas Moreau"),
            composer: Some("Lucas Moreau"),
            original_lyricist: Some("Lucas Moreau"),
            recording_date: Some("2025-05-15"),
            release_date: Some("2025-06-01"),
            original_release_date: Some("2025-04-10"),
            initial_key: Some("F#m"),
            color: Some("Midnight Indigo"),
            mood: Some("Propulsive"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/25_Velocity_of_One.ape"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2025) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #25 (ape) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-25-ape"),
            podcast_keywords: Some("audio, rust, flutter, ape, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (29 Tracks)"),
            track_subtitle: Some("[APE Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Velocity_of_One.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 25"),
        },
    },
    TrackExpect {
        rel_path: "27_\u{00a1}Yo_me_opongo_.caf",
        req_tag_fmt: "CAF",
        id3v2_version: None,
        title: Some("¡Yo me opongo!"),
        track_artist: Some("Gabriel Peña"),
        album: Some("Sentimientos de Amargue"),
        album_artist: None,
        year: Some(2024),
        genre: Some("Bachata"),
        track_number: Some(27),
        track_total: Some(29),
        disc_number: None,
        disc_total: None,
        lyrics: None,
        comment: Some("Copyright-free CAF fixture 27_¡Yo_me_opongo_.caf"),
        bpm: Some(130.0),
        rg_tg: None,
        rg_tp: None,
        rg_ag: None,
        rg_ap: None,
        pictures: &[],
        chapters: &[],
        custom_tags: &[],
        extended: ExtendedExpect {
            music_brainz_recording_id: None,
            music_brainz_track_id: None,
            music_brainz_release_id: None,
            music_brainz_release_group_id: None,
            music_brainz_artist_id: None,
            music_brainz_release_artist_id: None,
            music_brainz_work_id: None,
            music_brainz_release_type: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            isrc: None,
            barcode: None,
            catalog_number: None,
            arranger: None,
            conductor: None,
            director: None,
            engineer: None,
            lyricist: None,
            mix_dj: None,
            mix_engineer: None,
            performer: None,
            producer: None,
            publisher: None,
            label: None,
            remixer: None,
            writer: None,
            composer: Some("Gabriel Peña"),
            original_lyricist: None,
            recording_date: Some("2024"),
            release_date: None,
            original_release_date: None,
            initial_key: Some("Am"),
            color: None,
            mood: None,
            audio_file_url: None,
            audio_source_url: None,
            commercial_information_url: None,
            copyright_url: None,
            track_artist_url: None,
            radio_station_url: None,
            payment_url: None,
            publisher_url: None,
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2024) Chomusuke Studio"),
            license: None,
            podcast_description: None,
            podcast_series_category: None,
            podcast_url: None,
            podcast_global_unique_id: None,
            podcast_keywords: None,
            set_subtitle: None,
            show_name: None,
            content_group: None,
            track_subtitle: None,
            language: None,
            script: None,
            parental_advisory: None,
            file_owner: None,
            original_file_name: None,
            original_media_type: None,
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("Lavf62.3.100"),
            encoder_settings: None,
        },
    },
    TrackExpect {
        rel_path: "29_\u{99c6}\u{3051}\u{629c}\u{3051}\u{3066}\u{3001}\u{3053}\u{306e}\u{7a7a}\u{3092}.dsf",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("駆け抜けて、この空を"),
        track_artist: Some("桜庭 凛 (Rin Sakuraba)"),
        album: Some("光のまにまに"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("J-Pop"),
        track_number: Some(29),
        track_total: Some(30),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("蒼い風を切って、どこまでも駆け抜ける！"),
        comment: Some("Royalty-free fixture 29_駆け抜けて、この空を.dsf generated for miniaudio_player"),
        bpm: Some(138.0),
        rg_tg: Some("-3.40 dB"),
        rg_tp: Some("0.988553"),
        rg_ag: Some("-3.40 dB"),
        rg_ap: Some("0.988553"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 69688 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 58762), ("Climax & Outro", 117524)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("0f681a3e-9272-66a1-18ff-ef3a860d381f"),
            music_brainz_track_id: Some("5b6de209-7c14-9d26-6fa1-9030b5077920"),
            music_brainz_release_id: Some("fd82e20e-c62c-185f-8a7d-b57007742c59"),
            music_brainz_release_group_id: Some("c38c4721-13f8-ba5a-b1c3-f291f402b5c6"),
            music_brainz_artist_id: Some("6b0d9ce3-3e6e-1921-2ecd-81c3aa28aa39"),
            music_brainz_release_artist_id: Some("ddf57148-ac0b-9684-73d9-181d84157c4e"),
            music_brainz_work_id: Some("4317f5a2-9872-1e38-85f1-a3ea5c88a03c"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("a04efdb2-a8ba-9b02-0bd5-43e9760bd1ea"),
            acoust_id_fingerprint: Some("AQADt0f681a3e927266a118ffef3a860d_CC0_MINIAUDIO_29"),
            isrc: Some("ZZCHM2600029"),
            barcode: Some("000000000029"),
            catalog_number: Some("MAP-CAT-029"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("桜庭 凛 (Rin Sakuraba)"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("桜庭 凛 (Rin Sakuraba) (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("桜庭 凛 (Rin Sakuraba)"),
            composer: Some("桜庭 凛 (Rin Sakuraba)"),
            original_lyricist: Some("桜庭 凛 (Rin Sakuraba)"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("D"),
            color: Some("Midnight Indigo"),
            mood: Some("Soaring"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/29_%E9%A7%86%E3%81%91%E6%8A%9C%E3%81%91%E3%81%A6%E3%80%81%E3%81%93%E3%81%AE%E7%A9%BA%E3%82%92.dsf"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #29 (dsf) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-29-dsf"),
            podcast_keywords: Some("audio, rust, flutter, dsf, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (30 Tracks)"),
            track_subtitle: Some("[DSF Reference Edition]"),
            language: Some("jpn"),
            script: Some("Jpan"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("駆け抜けて、この空を.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 29"),
        },
    },
    TrackExpect {
        rel_path: "30_Where_the_Torrent_Ceases.dff",
        req_tag_fmt: "ID3v2",
        id3v2_version: Some(RustId3v2Version::V4),
        title: Some("Where the Torrent Ceases"),
        track_artist: Some("Soren Lindholm"),
        album: Some("Between the Rain and Light"),
        album_artist: Some("Chomusuke Ensemble"),
        year: Some(2026),
        genre: Some("Orchestral Cinematic"),
        track_number: Some(30),
        track_total: Some(30),
        disc_number: Some(1),
        disc_total: Some(2),
        lyrics: Some("[00:06.00]Beyond the raging waters the valley holds its breath\n[00:24.00]Where the torrent ceases, golden stillness wakes"),
        comment: Some("Royalty-free fixture 30_Where_the_Torrent_Ceases.dff generated for miniaudio_player"),
        bpm: Some(98.0),
        rg_tg: Some("-3.30 dB"),
        rg_tp: Some("0.944061"),
        rg_ag: Some("-3.30 dB"),
        rg_ap: Some("0.944061"),
        pictures: &[ExpectedPic { pic_type: RustPictureType::CoverFront, mime: RustMimeType::Jpeg, desc: Some("Front Cover"), byte_len: 65202 }],
        chapters: &[("Intro & Theme", 0), ("Main Progression", 59002), ("Climax & Outro", 118004)],
        custom_tags: &[("STUDIO_ENGINE", "miniaudio_player"), ("ASSET_LICENSE", "CC0-1.0")],
        extended: ExtendedExpect {
            music_brainz_recording_id: Some("22e6173c-7660-f085-546b-e2280f7dcc7d"),
            music_brainz_track_id: Some("34cb80b1-f32c-e576-c68d-c4669898a989"),
            music_brainz_release_id: Some("6e84f95f-c930-3a5a-39c3-60e99856e805"),
            music_brainz_release_group_id: Some("b679c54e-2aa1-254c-7fe1-0c40b7be579b"),
            music_brainz_artist_id: Some("4ac6d77c-1b8c-de2e-4faf-167c24b3e96a"),
            music_brainz_release_artist_id: Some("23b66628-e8ca-70f4-2ba9-8bd34c5eae76"),
            music_brainz_work_id: Some("73e4bb6b-c723-bce9-1c68-ba8f832d75ab"),
            music_brainz_release_type: Some("Album"),
            acoust_id: Some("9d21de29-978a-07c1-c875-a382334e7c01"),
            acoust_id_fingerprint: Some("AQADt22e6173c7660f085546be2280f7d_CC0_MINIAUDIO_30"),
            isrc: Some("ZZCHM2600030"),
            barcode: Some("000000000030"),
            catalog_number: Some("MAP-CAT-030"),
            arranger: Some("Lukas Lind"),
            conductor: Some("Nadia Alverez"),
            director: Some("Taro Watanabe"),
            engineer: Some("Javier Studio Lab"),
            lyricist: Some("Soren Lindholm"),
            mix_dj: Some("DJ Chomusuke"),
            mix_engineer: Some("Mina Solberg"),
            performer: Some("Soren Lindholm (Synth & Vocals)"),
            producer: Some("Chomusuke Production"),
            publisher: Some("Chomusuke Open Audio Press"),
            label: Some("Chomusuke Open Records"),
            remixer: Some("Studio DSP Rework"),
            writer: Some("Soren Lindholm"),
            composer: Some("Soren Lindholm"),
            original_lyricist: Some("Soren Lindholm"),
            recording_date: Some("2026-05-15"),
            release_date: Some("2026-06-01"),
            original_release_date: Some("2026-04-10"),
            initial_key: Some("Dm"),
            color: Some("Midnight Indigo"),
            mood: Some("Cinematic"),
            audio_file_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets/blob/main/30_Where_the_Torrent_Ceases.dff"),
            audio_source_url: Some("https://github.com/chomusuke-mk/miniaudio_player"),
            commercial_information_url: Some("https://pub.dev/packages/miniaudio_player"),
            copyright_url: Some("https://creativecommons.org/publicdomain/zero/1.0/"),
            track_artist_url: Some("https://github.com/chomusuke-mk"),
            radio_station_url: Some("https://chomusuke-mk.github.io/radio"),
            payment_url: Some("https://pub.dev/packages/miniaudio_player/license"),
            publisher_url: Some("https://github.com/chomusuke-mk/miniaudio_player_assets"),
            copyright_message: Some("CC0 1.0 Public Domain Dedication (2026) Chomusuke Studio"),
            license: Some("CC0-1.0"),
            podcast_description: Some("Copyright-free fixture #30 (dff) for miniaudio_player testing."),
            podcast_series_category: Some("Audio Testing / DSP Showcase"),
            podcast_url: Some("https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player_assets/main/hls/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8"),
            podcast_global_unique_id: Some("miniaudio-fixture-30-dff"),
            podcast_keywords: Some("audio, rust, flutter, dff, lossless-test"),
            set_subtitle: Some("Disc 1: Format Coverage Suite"),
            show_name: Some("Miniaudio Audio Showcase"),
            content_group: Some("Miniaudio Format Matrix (30 Tracks)"),
            track_subtitle: Some("[DFF Reference Edition]"),
            language: Some("eng"),
            script: Some("Latn"),
            parental_advisory: Some("0"),
            file_owner: Some("miniaudio_player Test Suite"),
            original_file_name: Some("Where_the_Torrent_Ceases.mp4"),
            original_media_type: Some("DIG"),
            encoded_by: Some("miniaudio_player build_assets.py"),
            encoder_software: Some("FFmpeg + Mutagen + Pillow"),
            encoder_settings: Some("48kHz / Mastering Profile 30"),
        },
    }
];

fn verify_image_magic(mime: RustMimeType, bytes: &[u8]) -> bool {
    match mime {
        RustMimeType::Jpeg => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        RustMimeType::Png => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        RustMimeType::Webp => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        RustMimeType::Gif => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        RustMimeType::Bmp => bytes.starts_with(b"BM"),
        _ => !bytes.is_empty(),
    }
}

fn verify_track_metadata(exp: &TrackExpect, meta: &RustAudioMetadata) -> Vec<String> {
    let mut errs = Vec::new();

    if !meta.tag_formats.iter().any(|f| f == exp.req_tag_fmt) {
        errs.push(format!("tag_formats={:?} missing {:?}", meta.tag_formats, exp.req_tag_fmt));
    }
    if meta.id3v2_version != exp.id3v2_version {
        errs.push(format!("id3v2_version={:?} != expected {:?}", meta.id3v2_version, exp.id3v2_version));
    }

    macro_rules! chk_opt {
        ($name:expr, $actual:expr, $expected:expr) => {
            if $expected.is_some() && $actual.as_deref() != $expected {
                errs.push(format!("{}: got {:?} != expected {:?}", $name, $actual, $expected));
            }
        };
    }
    macro_rules! chk_eq {
        ($name:expr, $actual:expr, $expected:expr) => {
            if $actual != $expected {
                errs.push(format!("{}: got {:?} != expected {:?}", $name, $actual, $expected));
            }
        };
    }

    chk_eq!("title", meta.title.as_deref(), exp.title);
    chk_eq!("track_artist", meta.track_artist.as_deref(), exp.track_artist);
    chk_eq!("album", meta.album.as_deref(), exp.album);
    chk_eq!("album_artist", meta.album_artist.as_deref(), exp.album_artist);
    chk_eq!("year", meta.year, exp.year);
    chk_eq!("genre", meta.genre.as_deref(), exp.genre);
    chk_eq!("track_number", meta.track_number, exp.track_number);
    chk_eq!("track_total", meta.track_total, exp.track_total);
    chk_eq!("disc_number", meta.disc_number, exp.disc_number);
    chk_eq!("disc_total", meta.disc_total, exp.disc_total);
    chk_eq!("lyrics", meta.lyrics.as_deref(), exp.lyrics);
    chk_eq!("comment", meta.comment.as_deref(), exp.comment);
    match (meta.bpm, exp.bpm) {
        (Some(a), Some(b)) if (a - b).abs() < 0.05 => {}
        (None, None) => {}
        _ => errs.push(format!("bpm: got {:?} != expected {:?}", meta.bpm, exp.bpm)),
    }
    chk_eq!("replay_gain_track_gain", meta.replay_gain_track_gain.as_deref(), exp.rg_tg);
    chk_eq!("replay_gain_track_peak", meta.replay_gain_track_peak.as_deref(), exp.rg_tp);
    chk_eq!("replay_gain_album_gain", meta.replay_gain_album_gain.as_deref(), exp.rg_ag);
    chk_eq!("replay_gain_album_peak", meta.replay_gain_album_peak.as_deref(), exp.rg_ap);

    // Pictures verification (exact count + per-picture verification regardless of ordering)
    if meta.pictures.len() != exp.pictures.len() {
        errs.push(format!(
            "pictures.len()={} != expected {} (actual={:?})",
            meta.pictures.len(),
            exp.pictures.len(),
            meta.pictures
                .iter()
                .map(|p| format!("{:?}/{:?}/{}B/{:?}", p.picture_type, p.mime_type, p.bytes.len(), p.description))
                .collect::<Vec<_>>()
        ));
    } else {
        for (idx, ep) in exp.pictures.iter().enumerate() {
            let matched = meta.pictures.iter().any(|ap| {
                ap.mime_type == Some(ep.mime)
                    && ap.bytes.len() == ep.byte_len
                    && ap.picture_type == ep.pic_type
                    && verify_image_magic(ep.mime, &ap.bytes)
                    && (ep.desc.is_none() || ap.description.as_deref() == ep.desc)
            });
            if !matched {
                errs.push(format!(
                    "picture[{}] missing match for ({:?}, {:?}, desc={:?}, {}B); actual={:?}",
                    idx,
                    ep.pic_type,
                    ep.mime,
                    ep.desc,
                    ep.byte_len,
                    meta.pictures
                        .iter()
                        .map(|p| format!("{:?}/{:?}/{}B/{:?}", p.picture_type, p.mime_type, p.bytes.len(), p.description))
                        .collect::<Vec<_>>()
                ));
            }
        }
    }

    // Chapters verification
    if meta.chapters.len() != exp.chapters.len() {
        errs.push(format!(
            "chapters.len()={} != expected {} (actual={:?})",
            meta.chapters.len(),
            exp.chapters.len(),
            meta.chapters
        ));
    } else {
        for (i, (etitle, estart)) in exp.chapters.iter().enumerate() {
            let ac = &meta.chapters[i];
            if ac.title != *etitle {
                errs.push(format!("chapter[{}].title={:?} != {:?}", i, ac.title, etitle));
            }
            if ac.start_ms.abs_diff(*estart) > 5 {
                errs.push(format!("chapter[{}].start_ms={} != ~{}", i, ac.start_ms, estart));
            }
            if ac.end_ms < ac.start_ms {
                errs.push(format!("chapter[{}].end_ms={} < start_ms={}", i, ac.end_ms, ac.start_ms));
            }
        }
    }

    // Extended 62 fields
    let x = &meta.extended;
    let ex = &exp.extended;
    chk_opt!("ext.music_brainz_recording_id", x.music_brainz_recording_id, ex.music_brainz_recording_id);
    chk_opt!("ext.music_brainz_track_id", x.music_brainz_track_id, ex.music_brainz_track_id);
    chk_opt!("ext.music_brainz_release_id", x.music_brainz_release_id, ex.music_brainz_release_id);
    chk_opt!("ext.music_brainz_release_group_id", x.music_brainz_release_group_id, ex.music_brainz_release_group_id);
    chk_opt!("ext.music_brainz_artist_id", x.music_brainz_artist_id, ex.music_brainz_artist_id);
    chk_opt!("ext.music_brainz_release_artist_id", x.music_brainz_release_artist_id, ex.music_brainz_release_artist_id);
    chk_opt!("ext.music_brainz_work_id", x.music_brainz_work_id, ex.music_brainz_work_id);
    chk_opt!("ext.music_brainz_release_type", x.music_brainz_release_type, ex.music_brainz_release_type);
    chk_opt!("ext.acoust_id", x.acoust_id, ex.acoust_id);
    chk_opt!("ext.acoust_id_fingerprint", x.acoust_id_fingerprint, ex.acoust_id_fingerprint);
    chk_opt!("ext.isrc", x.isrc, ex.isrc);
    chk_opt!("ext.barcode", x.barcode, ex.barcode);
    chk_opt!("ext.catalog_number", x.catalog_number, ex.catalog_number);
    chk_opt!("ext.arranger", x.arranger, ex.arranger);
    chk_opt!("ext.conductor", x.conductor, ex.conductor);
    chk_opt!("ext.director", x.director, ex.director);
    chk_opt!("ext.engineer", x.engineer, ex.engineer);
    chk_opt!("ext.lyricist", x.lyricist, ex.lyricist);
    chk_opt!("ext.mix_dj", x.mix_dj, ex.mix_dj);
    chk_opt!("ext.mix_engineer", x.mix_engineer, ex.mix_engineer);
    chk_opt!("ext.performer", x.performer, ex.performer);
    chk_opt!("ext.producer", x.producer, ex.producer);
    chk_opt!("ext.publisher", x.publisher, ex.publisher);
    chk_opt!("ext.label", x.label, ex.label);
    chk_opt!("ext.remixer", x.remixer, ex.remixer);
    chk_opt!("ext.writer", x.writer, ex.writer);
    chk_opt!("ext.composer", x.composer, ex.composer);
    chk_opt!("ext.original_lyricist", x.original_lyricist, ex.original_lyricist);
    chk_opt!("ext.recording_date", x.recording_date, ex.recording_date);
    chk_opt!("ext.release_date", x.release_date, ex.release_date);
    chk_opt!("ext.original_release_date", x.original_release_date, ex.original_release_date);
    chk_opt!("ext.initial_key", x.initial_key, ex.initial_key);
    chk_opt!("ext.color", x.color, ex.color);
    chk_opt!("ext.mood", x.mood, ex.mood);
    chk_opt!("ext.audio_file_url", x.audio_file_url, ex.audio_file_url);
    chk_opt!("ext.audio_source_url", x.audio_source_url, ex.audio_source_url);
    chk_opt!("ext.commercial_information_url", x.commercial_information_url, ex.commercial_information_url);
    chk_opt!("ext.copyright_url", x.copyright_url, ex.copyright_url);
    chk_opt!("ext.track_artist_url", x.track_artist_url, ex.track_artist_url);
    chk_opt!("ext.radio_station_url", x.radio_station_url, ex.radio_station_url);
    chk_opt!("ext.payment_url", x.payment_url, ex.payment_url);
    chk_opt!("ext.publisher_url", x.publisher_url, ex.publisher_url);
    chk_opt!("ext.copyright_message", x.copyright_message, ex.copyright_message);
    chk_opt!("ext.license", x.license, ex.license);
    chk_opt!("ext.podcast_description", x.podcast_description, ex.podcast_description);
    chk_opt!("ext.podcast_series_category", x.podcast_series_category, ex.podcast_series_category);
    chk_opt!("ext.podcast_url", x.podcast_url, ex.podcast_url);
    chk_opt!("ext.podcast_global_unique_id", x.podcast_global_unique_id, ex.podcast_global_unique_id);
    chk_opt!("ext.podcast_keywords", x.podcast_keywords, ex.podcast_keywords);
    chk_opt!("ext.set_subtitle", x.set_subtitle, ex.set_subtitle);
    chk_opt!("ext.show_name", x.show_name, ex.show_name);
    chk_opt!("ext.content_group", x.content_group, ex.content_group);
    chk_opt!("ext.track_subtitle", x.track_subtitle, ex.track_subtitle);
    chk_opt!("ext.language", x.language, ex.language);
    chk_opt!("ext.script", x.script, ex.script);
    chk_opt!("ext.parental_advisory", x.parental_advisory, ex.parental_advisory);
    chk_opt!("ext.file_owner", x.file_owner, ex.file_owner);
    chk_opt!("ext.original_file_name", x.original_file_name, ex.original_file_name);
    chk_opt!("ext.original_media_type", x.original_media_type, ex.original_media_type);
    chk_opt!("ext.encoded_by", x.encoded_by, ex.encoded_by);
    chk_opt!("ext.encoder_software", x.encoder_software, ex.encoder_software);
    chk_opt!("ext.encoder_settings", x.encoder_settings, ex.encoder_settings);

    // Custom tags: verify genuine custom tags exist AND zero standard/extended/bookkeeping leaks
    for &(ck, cv) in exp.custom_tags {
        match meta.custom_tags.iter().find(|f| f.key.eq_ignore_ascii_case(ck)) {
            Some(found) if found.value == cv => {}
            Some(found) => errs.push(format!("custom_tag {:?}: got {:?} != {:?}", ck, found.value, cv)),
            None => errs.push(format!("custom_tag {:?} missing (expected {:?})", ck, cv)),
        }
    }
    let unexpected_custom: Vec<String> = meta
        .custom_tags
        .iter()
        .filter(|f| !exp.custom_tags.iter().any(|(ck, _)| f.key.eq_ignore_ascii_case(ck)))
        .map(|f| format!("{}={:?}", f.key, f.value))
        .collect();
    if !unexpected_custom.is_empty() {
        errs.push(format!("leaked custom_tags ({}): {:?}", unexpected_custom.len(), unexpected_custom));
    }

    errs
}

fn percent_encode(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn decode_url_path(raw: &str) -> String {
    let stripped = raw.split('?').next().unwrap_or(raw).trim_start_matches('/');
    let bytes = stripped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct MetadataHttpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MetadataHttpServer {
    fn start(fixtures_dir: PathBuf) -> Self {
        let mut map: HashMap<String, Arc<[u8]>> = HashMap::new();
        for exp in EXPECTATIONS_28 {
            let full = fixtures_dir.join(exp.rel_path);
            let data = std::fs::read(&full)
                .unwrap_or_else(|e| panic!("Failed to read {:?}: {}", full, e));
            map.insert(exp.rel_path.to_string(), Arc::from(data));
        }
        let files = Arc::new(map);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind http test server");
        listener.set_nonblocking(true).expect("set nonblocking");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();

        let thread = thread::spawn(move || {
            let mut workers: Vec<JoinHandle<()>> = Vec::new();
            while !stop_c.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let f = files.clone();
                        workers.retain(|w| !w.is_finished());
                        workers.push(thread::spawn(move || Self::handle_client(stream, f)));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Self {
            port,
            stop,
            thread: Some(thread),
        }
    }

    fn url_for(&self, rel: &str) -> String {
        format!("http://127.0.0.1:{}/{}", self.port, percent_encode(rel))
    }

    fn handle_client(mut stream: TcpStream, files: Arc<HashMap<String, Arc<[u8]>>>) {
        let Ok(cloned) = stream.try_clone() else { return };
        let mut br = BufReader::new(cloned);
        let mut req_line = String::new();
        if br.read_line(&mut req_line).is_err() || req_line.is_empty() {
            return;
        }
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
        let raw_path = parts.next().unwrap_or("/");
        let rel_path = decode_url_path(raw_path);

        let mut range_hdr: Option<String> = None;
        loop {
            let mut h = String::new();
            if br.read_line(&mut h).is_err() || h.trim().is_empty() {
                break;
            }
            let low = h.to_ascii_lowercase();
            if let Some(rest) = low.strip_prefix("range:") {
                range_hdr = Some(rest.trim().to_string());
            }
        }

        let Some(data) = files.get(&rel_path) else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            return;
        };

        if method == "HEAD" {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            return;
        }

        if let Some(r) = range_hdr.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
            let (a, b) = r.split_once('-').unwrap_or(("0", ""));
            let start: usize = a.parse().unwrap_or(0);
            let end: usize = if b.is_empty() {
                data.len().saturating_sub(1)
            } else {
                b.parse()
                    .unwrap_or(data.len().saturating_sub(1))
                    .min(data.len().saturating_sub(1))
            };
            if start <= end && start < data.len() {
                let slice = &data[start..=end];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                    slice.len(),
                    start,
                    end,
                    data.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(slice);
                return;
            }
        }

        let hdr = format!(
            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            data.len()
        );
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.write_all(data);
    }
}

impl Drop for MetadataHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(jh) = self.thread.take() {
            let _ = jh.join();
        }
    }
}

fn make_source(id: i64, source: String) -> AudioSourceCore {
    AudioSourceCore {
        id,
        source,
        headers: None,
        data_bytes: None,
        replay_gain_db: None,
        replay_peak: None,
        resolve_in_dart: false,
    }
}

fn analysis_cfg() -> RustAnalysisConfig {
    RustAnalysisConfig {
        replay_gain: false,
        waveform: false,
        metadata: true,
        chromaprint: false,
        waveform_points: 100,
        target_lufs: -18.0,
        max_duration_ms: None,
    }
}

#[test]
fn test_metadata_coverage_all_28_local_files() {
    let mut failures = Vec::new();
    for (idx, exp) in EXPECTATIONS_28.iter().enumerate() {
        let path = FixtureResolver::resolve_str(exp.rel_path);
        let res = analyze_audio_source(make_source(idx as i64 + 1, path), analysis_cfg());
        match res {
            Err(e) => {
                let msg = format!("[FAIL] {} -> analyze_audio_source error: {}", exp.rel_path, e);
                println!("{}", msg);
                failures.push(msg);
            }
            Ok(analysis) => match analysis.metadata {
                None => {
                    let msg = format!("[FAIL] {} -> metadata is None", exp.rel_path);
                    println!("{}", msg);
                    failures.push(msg);
                }
                Some(ref meta) => {
                    let mut errs = verify_track_metadata(exp, meta);
                    if exp.rel_path.ends_with(".dff")
                        && !meta.tag_formats.iter().any(|f| f == "DffText")
                    {
                        errs.push(format!("tag_formats={:?} missing \"DffText\"", meta.tag_formats));
                    }
                    if errs.is_empty() {
                        println!(
                            "[PASS] {:48} | pics={} | chaps={} | fmts={:?} | custom={}",
                            exp.rel_path,
                            meta.pictures.len(),
                            meta.chapters.len(),
                            meta.tag_formats,
                            meta.custom_tags.len()
                        );
                    } else {
                        println!("[FAIL] {:48} ({} issues):", exp.rel_path, errs.len());
                        for e in &errs {
                            println!("       - {}", e);
                        }
                        failures.push(format!("{}: {}", exp.rel_path, errs.join("; ")));
                    }
                }
            },
        }
    }
    assert!(
        failures.is_empty(),
        "Local metadata coverage failed on {}/28 files:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn test_metadata_coverage_all_28_http_streaming() {
    let server = MetadataHttpServer::start(FixtureResolver::fixtures_dir());
    let mut failures = Vec::new();
    for (idx, exp) in EXPECTATIONS_28.iter().enumerate() {
        let url = server.url_for(exp.rel_path);
        let res = analyze_audio_source(make_source(idx as i64 + 101, url), analysis_cfg());
        match res {
            Err(e) => {
                let msg = format!("[HTTP FAIL] {} -> analyze_audio_source error: {}", exp.rel_path, e);
                println!("{}", msg);
                failures.push(msg);
            }
            Ok(analysis) => match analysis.metadata {
                None => {
                    let msg = format!("[HTTP FAIL] {} -> metadata is None", exp.rel_path);
                    println!("{}", msg);
                    failures.push(msg);
                }
                Some(ref meta) => {
                    let mut errs = verify_track_metadata(exp, meta);
                    if exp.rel_path.ends_with(".dff")
                        && !meta.tag_formats.iter().any(|f| f == "DffText")
                    {
                        errs.push(format!("tag_formats={:?} missing \"DffText\"", meta.tag_formats));
                    }
                    if errs.is_empty() {
                        println!(
                            "[HTTP PASS] {:48} | pics={} | chaps={} | fmts={:?}",
                            exp.rel_path,
                            meta.pictures.len(),
                            meta.chapters.len(),
                            meta.tag_formats
                        );
                    } else {
                        println!("[HTTP FAIL] {:48} ({} issues):", exp.rel_path, errs.len());
                        for e in &errs {
                            println!("            - {}", e);
                        }
                        failures.push(format!("{}: {}", exp.rel_path, errs.join("; ")));
                    }
                }
            },
        }
    }
    assert!(
        failures.is_empty(),
        "HTTP metadata coverage failed on {}/28 files:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn push_iff64_chunk(dst: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    dst.extend_from_slice(id);
    dst.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    dst.extend_from_slice(payload);
    if !payload.len().is_multiple_of(2) {
        dst.push(0);
    }
}

fn encode_synchsafe(n: usize) -> [u8; 4] {
    [
        ((n >> 21) & 0x7F) as u8,
        ((n >> 14) & 0x7F) as u8,
        ((n >> 7) & 0x7F) as u8,
        (n & 0x7F) as u8,
    ]
}

fn push_id3v24_text_frame(dst: &mut Vec<u8>, id: &[u8; 4], text: &str) {
    let payload_len = 1 + text.len();
    dst.extend_from_slice(id);
    dst.extend_from_slice(&encode_synchsafe(payload_len));
    dst.extend_from_slice(&[0x00, 0x00, 0x03]); // flags + UTF-8 encoding
    dst.extend_from_slice(text.as_bytes());
}

fn build_id3v24_album_and_png(album: &str) -> Vec<u8> {
    // Minimal valid 1x1 PNG header + chunks
    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    let mut frames = Vec::new();
    push_id3v24_text_frame(&mut frames, b"TALB", album);

    let mut apic = Vec::new();
    apic.push(0x00); // Latin-1
    apic.extend_from_slice(b"image/png\0");
    apic.push(0x03); // CoverFront
    apic.push(0x00); // empty description
    apic.extend_from_slice(TINY_PNG);
    frames.extend_from_slice(b"APIC");
    frames.extend_from_slice(&encode_synchsafe(apic.len()));
    frames.extend_from_slice(&[0x00, 0x00]);
    frames.extend_from_slice(&apic);

    let mut tag = Vec::with_capacity(10 + frames.len());
    tag.extend_from_slice(b"ID3");
    tag.extend_from_slice(&[0x04, 0x00, 0x00]);
    tag.extend_from_slice(&encode_synchsafe(frames.len()));
    tag.extend_from_slice(&frames);
    tag
}

fn build_metadata_dff(with_id3: bool) -> (Vec<u8>, usize, usize) {
    let raw_sr = 2_822_400u32;
    let mut body = Vec::new();
    push_iff64_chunk(&mut body, b"FVER", &0x0105_0000u32.to_be_bytes());

    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    push_iff64_chunk(&mut prop, b"FS  ", &raw_sr.to_be_bytes());
    let mut chnl = Vec::new();
    chnl.extend_from_slice(&2u16.to_be_bytes());
    chnl.extend_from_slice(b"SLFT");
    chnl.extend_from_slice(b"SRGT");
    push_iff64_chunk(&mut prop, b"CHNL", &chnl);
    let mut cmpr = Vec::new();
    cmpr.extend_from_slice(b"DSD ");
    let cname = b"not compressed";
    cmpr.push(cname.len() as u8);
    cmpr.extend_from_slice(cname);
    push_iff64_chunk(&mut prop, b"CMPR", &cmpr);
    push_iff64_chunk(&mut body, b"PROP", &prop);

    let head_len = 16 + body.len() + 12;
    let dsd_payload = vec![0x69u8; 8192 * 2];
    let tail_start = head_len + dsd_payload.len();
    push_iff64_chunk(&mut body, b"DSD ", &dsd_payload);

    let mut diin = Vec::new();
    for (id, text) in [(b"DIAR", "DFF Test Artist"), (b"DITI", "DFF Test Title")] {
        let mut sub = Vec::new();
        sub.extend_from_slice(&(text.len() as u32).to_be_bytes());
        sub.extend_from_slice(text.as_bytes());
        push_iff64_chunk(&mut diin, id, &sub);
    }
    push_iff64_chunk(&mut body, b"DIIN", &diin);

    let mut comt = Vec::new();
    let comment = b"DFF Studio Comment";
    comt.extend_from_slice(&1u16.to_be_bytes()); // num_comments
    comt.extend_from_slice(&2026u16.to_be_bytes()); // year
    comt.extend_from_slice(&[12, 29, 12, 0]); // month, day, hour, minute
    comt.extend_from_slice(&0u16.to_be_bytes()); // General
    comt.extend_from_slice(&0u16.to_be_bytes()); // reference
    comt.extend_from_slice(&(comment.len() as u32).to_be_bytes());
    comt.extend_from_slice(comment);
    push_iff64_chunk(&mut body, b"COMT", &comt);

    if with_id3 {
        let id3 = build_id3v24_album_and_png("DFF ID3 Album");
        push_iff64_chunk(&mut body, b"ID3 ", &id3);
    }

    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&((4 + body.len()) as u64).to_be_bytes());
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&body);
    (out, head_len, tail_start)
}

fn build_mp3_frames(count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(count * 417);
    for _ in 0..count {
        let start = out.len();
        out.resize(start + 417, 0);
        out[start] = 0xFF;
        out[start + 1] = 0xFB;
        out[start + 2] = 0x90;
        out[start + 3] = 0x00;
    }
    out
}

fn build_id3v1(title: &str, artist: &str, album: &str) -> [u8; 128] {
    let mut tag = [0u8; 128];
    tag[0..3].copy_from_slice(b"TAG");
    let copy_field = |dst: &mut [u8], s: &str| {
        let b = s.as_bytes();
        let n = b.len().min(dst.len());
        dst[..n].copy_from_slice(&b[..n]);
    };
    copy_field(&mut tag[3..33], title);
    copy_field(&mut tag[33..63], artist);
    copy_field(&mut tag[63..93], album);
    copy_field(&mut tag[93..97], "2026");
    tag[127] = 17; // Rock
    tag
}

fn push_l3v2_field(dst: &mut Vec<u8>, id: &[u8; 3], val: &str) {
    dst.extend_from_slice(id);
    dst.extend_from_slice(format!("{:05}", val.len()).as_bytes());
    dst.extend_from_slice(val.as_bytes());
}

#[test]
fn test_lofty_026_dff_metadata_full_and_sparse() {
    use miniaudio_player::buffer::StreamBuffer;
    use miniaudio_player::decoder::classifier::{ClassifiedSlice, StreamClassifier};
    use miniaudio_player::metadata::UniversalMetadataExtractor;

    // 1. Full-file analysis via analyze_audio_source (DIIN + COMT + ID3v2)
    let (dff_bytes, head_len, tail_start) = build_metadata_dff(true);
    let src = AudioSourceCore {
        id: 7001,
        source: "mem://synthetic.dff".to_string(),
        data_bytes: Some(dff_bytes.clone()),
        ..Default::default()
    };
    let analysis = analyze_audio_source(
        src,
        RustAnalysisConfig {
            replay_gain: true,
            waveform: true,
            metadata: true,
            chromaprint: true,
            waveform_points: 64,
            target_lufs: -18.0,
            max_duration_ms: None,
        },
    )
    .expect("analyze synthetic DFF");
    assert_eq!(analysis.audio_info.container_format, "DFF");
    assert_eq!(analysis.audio_info.codec, "DSD");
    let meta = analysis.metadata.expect("DFF metadata present");
    assert!(meta.tag_formats.iter().any(|f| f == "DffText"), "missing DffText: {:?}", meta.tag_formats);
    assert!(meta.tag_formats.iter().any(|f| f == "ID3v2"), "missing ID3v2: {:?}", meta.tag_formats);
    assert_eq!(meta.album.as_deref(), Some("DFF ID3 Album"));
    assert_eq!(meta.comment.as_deref(), Some("DFF Studio Comment"));
    assert_eq!(meta.pictures.len(), 1);

    // 2. Sparse MetadataStreamReader extraction using StreamClassifier::classify_initial_stream
    let sparse = StreamBuffer::new_sparse(StreamBuffer::DEFAULT_MIN_GROWTH, Some(dff_bytes.len() as u64));
    let (_, slices) = StreamClassifier::classify_initial_stream(
        &dff_bytes[..head_len],
        Some((&dff_bytes[tail_start..], tail_start as u64)),
        dff_bytes.len() as i64,
    );
    for slice in slices {
        if let ClassifiedSlice::MetadataChunk { offset, data } = slice {
            sparse.commit_chunk(offset, data).expect("write sparse metadata chunk");
        }
    }
    sparse.mark_eof();
    let sparse_meta = UniversalMetadataExtractor::extract(&sparse, "DFF", None, None);
    assert!(sparse_meta.tag_formats.iter().any(|f| f == "DffText"));
    assert!(sparse_meta.tag_formats.iter().any(|f| f == "ID3v2"));
    assert_eq!(sparse_meta.comment.as_deref(), Some("DFF Studio Comment"));
    assert_eq!(sparse_meta.album.as_deref(), Some("DFF ID3 Album"));
    assert_eq!(sparse_meta.pictures.len(), 1);

    // 3. DIIN + COMT without ID3v2 confirms title/artist/comment directly from DffText
    let (dff_only, _, _) = build_metadata_dff(false);
    let buf_only = StreamBuffer::new_sparse(StreamBuffer::DEFAULT_MIN_GROWTH, Some(dff_only.len() as u64));
    buf_only.commit_chunk(0, &dff_only).unwrap();
    buf_only.mark_eof();
    let meta_only = UniversalMetadataExtractor::extract(&buf_only, "DFF", None, None);
    assert!(meta_only.tag_formats.iter().any(|f| f == "DffText"));
    assert_eq!(meta_only.title.as_deref(), Some("DFF Test Title"));
    assert_eq!(meta_only.track_artist.as_deref(), Some("DFF Test Artist"));
    assert_eq!(meta_only.comment.as_deref(), Some("DFF Studio Comment"));
}

#[test]
fn test_lofty_026_lyrics3_v1_v2_and_aiff_comt() {
    use miniaudio_player::buffer::StreamBuffer;
    use miniaudio_player::metadata::UniversalMetadataExtractor;

    // 1. Lyrics3 v1
    let mut mp3_v1 = build_mp3_frames(8);
    mp3_v1.extend_from_slice(b"LYRICSBEGINLine one of v1 lyrics\r\nLine twoLYRICSEND");
    mp3_v1.extend_from_slice(&build_id3v1("V1 Title", "V1 Artist", "V1 Album"));
    let buf_v1 = StreamBuffer::new_sparse(StreamBuffer::DEFAULT_MIN_GROWTH, Some(mp3_v1.len() as u64));
    buf_v1.commit_chunk(0, &mp3_v1).unwrap();
    buf_v1.mark_eof();
    let meta_v1 = UniversalMetadataExtractor::extract(&buf_v1, "MP3", None, None);
    assert!(meta_v1.tag_formats.iter().any(|f| f == "Lyrics3"), "got {:?}", meta_v1.tag_formats);
    assert!(meta_v1.tag_formats.iter().any(|f| f == "ID3v1"), "got {:?}", meta_v1.tag_formats);
    assert_eq!(meta_v1.lyrics.as_deref(), Some("Line one of v1 lyrics\r\nLine two"));

    // 2. Lyrics3 v2 (untruncated ETT/EAR/EAL must win over 30-char truncated ID3v1 fields)
    let long_title = "An Extraordinarily Long Lyrics3v2 Track Title";
    let long_artist = "An Extraordinarily Long Lyrics3v2 Artist Name";
    let long_album = "An Extraordinarily Long Lyrics3v2 Album Title";
    let mut body = b"LYRICSBEGIN".to_vec();
    push_l3v2_field(&mut body, b"IND", "110");
    push_l3v2_field(&mut body, b"LYR", "[00:01]Verse one\r\n[00:05]Verse two");
    push_l3v2_field(&mut body, b"INF", "Lyrics3v2 Info Comment");
    push_l3v2_field(&mut body, b"AUT", "Lyrics3v2 Poet");
    push_l3v2_field(&mut body, b"ETT", long_title);
    push_l3v2_field(&mut body, b"EAR", long_artist);
    push_l3v2_field(&mut body, b"EAL", long_album);
    let mut mp3_v2 = build_mp3_frames(8);
    let size_str = format!("{:06}", body.len());
    mp3_v2.extend_from_slice(&body);
    mp3_v2.extend_from_slice(size_str.as_bytes());
    mp3_v2.extend_from_slice(b"LYRICS200");
    mp3_v2.extend_from_slice(&build_id3v1(&long_title[..30], &long_artist[..30], &long_album[..30]));
    let buf_v2 = StreamBuffer::new_sparse(StreamBuffer::DEFAULT_MIN_GROWTH, Some(mp3_v2.len() as u64));
    buf_v2.commit_chunk(0, &mp3_v2).unwrap();
    buf_v2.mark_eof();
    let meta_v2 = UniversalMetadataExtractor::extract(&buf_v2, "MP3", None, None);
    assert!(meta_v2.tag_formats.iter().any(|f| f == "Lyrics3v2"), "got {:?}", meta_v2.tag_formats);
    assert_eq!(meta_v2.lyrics.as_deref(), Some("[00:01]Verse one\r\n[00:05]Verse two"));
    assert_eq!(meta_v2.comment.as_deref(), Some("Lyrics3v2 Info Comment"));
    assert_eq!(meta_v2.extended.lyricist.as_deref(), Some("Lyrics3v2 Poet"));
    assert_eq!(meta_v2.title.as_deref(), Some(long_title));
    assert_eq!(meta_v2.track_artist.as_deref(), Some(long_artist));
    assert_eq!(meta_v2.album.as_deref(), Some(long_album));
    assert_eq!(meta_v2.year, Some(2026));

    // 3. AIFF COMT companion comment regression (lofty 0.26 PR #772)
    let push_aiff_chunk = |dst: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]| {
        dst.extend_from_slice(id);
        dst.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        dst.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            dst.push(0);
        }
    };
    let mut aiff_body = Vec::new();
    aiff_body.extend_from_slice(b"AIFF");
    let comm: [u8; 18] = [
        0x00, 0x02, // channels = 2
        0x00, 0x00, 0x00, 0x64, // numSampleFrames = 100
        0x00, 0x10, // sampleSize = 16
        0x40, 0x0E, 0xAC, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 44100 Hz IEEE-80
    ];
    push_aiff_chunk(&mut aiff_body, b"COMM", &comm);
    let comt_text = b"AIFF COMT Regression Check";
    let mut comt = Vec::new();
    comt.extend_from_slice(&1u16.to_be_bytes());
    comt.extend_from_slice(&0u32.to_be_bytes());
    comt.extend_from_slice(&0u16.to_be_bytes());
    comt.extend_from_slice(&(comt_text.len() as u16).to_be_bytes());
    comt.extend_from_slice(comt_text);
    push_aiff_chunk(&mut aiff_body, b"COMT", &comt);
    let mut ssnd = vec![0u8; 8 + 400];
    ssnd[..8].fill(0);
    push_aiff_chunk(&mut aiff_body, b"SSND", &ssnd);

    let mut aiff = Vec::with_capacity(8 + aiff_body.len());
    aiff.extend_from_slice(b"FORM");
    aiff.extend_from_slice(&(aiff_body.len() as u32).to_be_bytes());
    aiff.extend_from_slice(&aiff_body);
    let buf_aiff = StreamBuffer::new_sparse(StreamBuffer::DEFAULT_MIN_GROWTH, Some(aiff.len() as u64));
    buf_aiff.commit_chunk(0, &aiff).unwrap();
    buf_aiff.mark_eof();
    let meta_aiff = UniversalMetadataExtractor::extract(&buf_aiff, "AIFF", None, None);
    assert!(meta_aiff.tag_formats.iter().any(|f| f == "AiffText"), "got {:?}", meta_aiff.tag_formats);
    assert_eq!(meta_aiff.comment.as_deref(), Some("AIFF COMT Regression Check"));
}

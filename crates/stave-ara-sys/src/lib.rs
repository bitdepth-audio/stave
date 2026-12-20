//! The raw ARA 2 ABI (Celemony's Audio Random Access, `ARAInterface.h`
//! and `ARAVST3.h` of the ARA_API, API generation 2.0 Final … 2.3 Final),
//! hand-written like `stave-vst3-sys`: types, constants, the versioned
//! interface structs and the VST3 companion interfaces. No logic.
//!
//! Layout follows the header's packing rule: natural alignment (pack 8)
//! on ARM, pack 1 on x86. Every versioned struct starts with
//! `struct_size`; a field past the size the other side reports is
//! absent ([`implements`]). Function pointers the other side fills are
//! `Option`s, so a null one never becomes a call.
//!
//! References (`…Ref`) are the plug-in's opaque objects; host references
//! (`…HostRef`) are ours, handed back verbatim in every callback.

#![cfg_attr(not(test), no_std)]
#![allow(non_camel_case_types)]

use core::ffi::{c_char, c_void};

use stave_vst3_sys::{make_tuid, FUnknown, Tuid};

/// One ARA struct: `repr(C)`, packed to 1 byte on x86 as the header's
/// `#pragma pack(push, 1)` asks (natural alignment elsewhere).
macro_rules! ara_struct {
    ($(#[$m:meta])* pub struct $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), repr(C, packed))]
        #[cfg_attr(not(any(target_arch = "x86", target_arch = "x86_64")), repr(C))]
        #[derive(Copy, Clone)]
        pub struct $name { $($body)* }
    };
}

/// An opaque reference type: a pointer to a never-defined struct.
macro_rules! opaque {
    ($($name:ident),* $(,)?) => {$(
        #[repr(C)]
        pub struct $name { _private: [u8; 0] }
    )*};
}

// ---------------------------------------------------------------------------
// Basic types
// ---------------------------------------------------------------------------

pub type ARABool = i32;
pub const TRUE: ARABool = 1;
pub const FALSE: ARABool = 0;
pub type ARAUtf8String = *const c_char;
pub type ARAPersistentID = *const c_char;
pub type ARATimePosition = f64;
pub type ARATimeDuration = f64;
pub type ARASamplePosition = i64;
pub type ARASampleCount = i64;
pub type ARAQuarterPosition = f64;
pub type ARASampleRate = f64;
pub type ARAChannelCount = i32;
pub type ARASize = usize;

/// `ARAAPIGeneration`.
pub type ARAAPIGeneration = i32;
pub const API_GENERATION_2_0_FINAL: ARAAPIGeneration = 4;
pub const API_GENERATION_2_X_DRAFT: ARAAPIGeneration = 5;
pub const API_GENERATION_2_3_FINAL: ARAAPIGeneration = 6;

/// `ARAChannelArrangementDataType`.
pub const CHANNEL_ARRANGEMENT_UNDEFINED: i32 = 0;

/// `ARAPlaybackTransformationFlags`.
pub type ARAPlaybackTransformationFlags = i32;
pub const PLAYBACK_TRANSFORMATION_NO_CHANGES: i32 = 0;
pub const PLAYBACK_TRANSFORMATION_TIMESTRETCH: i32 = 1 << 0;
pub const PLAYBACK_TRANSFORMATION_TIMESTRETCH_REFLECTING_TEMPO: i32 = 1 << 1;
pub const PLAYBACK_TRANSFORMATION_CONTENT_BASED_FADE_AT_TAIL: i32 = 1 << 2;
pub const PLAYBACK_TRANSFORMATION_CONTENT_BASED_FADE_AT_HEAD: i32 = 1 << 3;

/// `ARAContentUpdateFlags`.
pub type ARAContentUpdateFlags = i32;
pub const CONTENT_UPDATE_EVERYTHING_CHANGED: i32 = 0;
pub const CONTENT_UPDATE_SIGNAL_SCOPE_REMAINS_UNCHANGED: i32 = 1 << 0;
pub const CONTENT_UPDATE_NOTE_SCOPE_REMAINS_UNCHANGED: i32 = 1 << 1;
pub const CONTENT_UPDATE_TIMING_SCOPE_REMAINS_UNCHANGED: i32 = 1 << 2;

/// `ARAContentType`.
pub type ARAContentType = i32;
pub const CONTENT_TYPE_NOTES: i32 = 10;
pub const CONTENT_TYPE_TEMPO_ENTRIES: i32 = 20;
pub const CONTENT_TYPE_BAR_SIGNATURES: i32 = 21;
pub const CONTENT_TYPE_STATIC_TUNING: i32 = 31;
pub const CONTENT_TYPE_KEY_SIGNATURES: i32 = 42;
pub const CONTENT_TYPE_SHEET_CHORDS: i32 = 45;

/// `ARAContentGrade`.
pub type ARAContentGrade = i32;
pub const CONTENT_GRADE_INITIAL: i32 = 0;
pub const CONTENT_GRADE_DETECTED: i32 = 1;
pub const CONTENT_GRADE_ADJUSTED: i32 = 2;
pub const CONTENT_GRADE_APPROVED: i32 = 3;

/// `ARAAnalysisProgressState`.
pub type ARAAnalysisProgressState = i32;
pub const ANALYSIS_PROGRESS_STARTED: i32 = 0;
pub const ANALYSIS_PROGRESS_UPDATED: i32 = 1;
pub const ANALYSIS_PROGRESS_COMPLETED: i32 = 2;

/// `ARAAssertCategory`.
pub type ARAAssertCategory = i32;

/// `ARAPlugInInstanceRoleFlags`.
pub type ARAPlugInInstanceRoleFlags = i32;
pub const PLAYBACK_RENDERER_ROLE: i32 = 1 << 0;
pub const EDITOR_RENDERER_ROLE: i32 = 1 << 1;
pub const EDITOR_VIEW_ROLE: i32 = 1 << 2;
pub const ALL_ROLES: i32 = PLAYBACK_RENDERER_ROLE | EDITOR_RENDERER_ROLE | EDITOR_VIEW_ROLE;

pub type ARAAssertFunction =
    Option<unsafe extern "C" fn(ARAAssertCategory, *const c_void, *const c_char)>;

// ---------------------------------------------------------------------------
// References
// ---------------------------------------------------------------------------

opaque!(
    MusicalContext,
    RegionSequence,
    AudioSource,
    AudioModification,
    PlaybackRegion,
    ContentReader,
    DocumentController,
    PlaybackRenderer,
    EditorRenderer,
    EditorView,
    PlugInExtension,
);
pub type ARAMusicalContextRef = *mut MusicalContext;
pub type ARARegionSequenceRef = *mut RegionSequence;
pub type ARAAudioSourceRef = *mut AudioSource;
pub type ARAAudioModificationRef = *mut AudioModification;
pub type ARAPlaybackRegionRef = *mut PlaybackRegion;
pub type ARAContentReaderRef = *mut ContentReader;
pub type ARADocumentControllerRef = *mut DocumentController;
pub type ARAPlaybackRendererRef = *mut PlaybackRenderer;
pub type ARAEditorRendererRef = *mut EditorRenderer;
pub type ARAEditorViewRef = *mut EditorView;
pub type ARAPlugInExtensionRef = *mut PlugInExtension;

/// Every host reference: a pointer the host chose, opaque to the plug-in.
pub type HostRef = *mut c_void;

// ---------------------------------------------------------------------------
// Model graph object properties
// ---------------------------------------------------------------------------

ara_struct! {
    pub struct ARAColor {
        pub r: f32,
        pub g: f32,
        pub b: f32,
    }
}

ara_struct! {
    pub struct ARADocumentProperties {
        pub struct_size: ARASize,
        pub name: ARAUtf8String,
    }
}

ara_struct! {
    pub struct ARAMusicalContextProperties {
        pub struct_size: ARASize,
        pub name: ARAUtf8String,
        pub order_index: i32,
        pub color: *const ARAColor,
    }
}

ara_struct! {
    pub struct ARARegionSequenceProperties {
        pub struct_size: ARASize,
        pub name: ARAUtf8String,
        pub order_index: i32,
        pub musical_context_ref: ARAMusicalContextRef,
        pub color: *const ARAColor,
    }
}

ara_struct! {
    pub struct ARAAudioSourceProperties {
        pub struct_size: ARASize,
        pub name: ARAUtf8String,
        pub persistent_id: ARAPersistentID,
        pub sample_count: ARASampleCount,
        pub sample_rate: ARASampleRate,
        pub channel_count: ARAChannelCount,
        pub merits_64_bit_samples: ARABool,
        pub channel_arrangement_data_type: i32,
        pub channel_arrangement: *const c_void,
    }
}

ara_struct! {
    pub struct ARAAudioModificationProperties {
        pub struct_size: ARASize,
        pub name: ARAUtf8String,
        pub persistent_id: ARAPersistentID,
    }
}

ara_struct! {
    pub struct ARAPlaybackRegionProperties {
        pub struct_size: ARASize,
        pub transformation_flags: ARAPlaybackTransformationFlags,
        pub start_in_modification_time: ARATimePosition,
        pub duration_in_modification_time: ARATimeDuration,
        pub start_in_playback_time: ARATimePosition,
        pub duration_in_playback_time: ARATimeDuration,
        /// Deprecated since 2.0 (the region sequence names the context);
        /// still sent, as the header asks.
        pub musical_context_ref: ARAMusicalContextRef,
        pub region_sequence_ref: ARARegionSequenceRef,
        pub name: ARAUtf8String,
        pub color: *const ARAColor,
    }
}

// ---------------------------------------------------------------------------
// Content reading
// ---------------------------------------------------------------------------

ara_struct! {
    pub struct ARAContentTimeRange {
        pub start: ARATimePosition,
        pub duration: ARATimeDuration,
    }
}

ara_struct! {
    pub struct ARAContentTempoEntry {
        pub time_position: ARATimePosition,
        pub quarter_position: ARAQuarterPosition,
    }
}

ara_struct! {
    pub struct ARAContentBarSignature {
        pub numerator: i32,
        pub denominator: i32,
        pub position: ARAQuarterPosition,
    }
}

ara_struct! {
    pub struct ARAContentNote {
        pub frequency: f32,
        pub pitch_number: i32,
        pub volume: f32,
        pub start_position: ARATimePosition,
        pub attack_duration: ARATimeDuration,
        pub note_duration: ARATimeDuration,
        pub signal_duration: ARATimeDuration,
    }
}

// ---------------------------------------------------------------------------
// Host side controller interfaces (what the host implements)
// ---------------------------------------------------------------------------

ara_struct! {
    pub struct ARAAudioAccessControllerInterface {
        pub struct_size: ARASize,
        pub create_audio_reader_for_source:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARABool) -> HostRef>,
        pub read_audio_samples: Option<
            unsafe extern "C" fn(
                HostRef,
                HostRef,
                ARASamplePosition,
                ARASampleCount,
                *const *mut c_void,
            ) -> ARABool,
        >,
        pub destroy_audio_reader: Option<unsafe extern "C" fn(HostRef, HostRef)>,
    }
}

ara_struct! {
    pub struct ARAArchivingControllerInterface {
        pub struct_size: ARASize,
        pub get_archive_size: Option<unsafe extern "C" fn(HostRef, HostRef) -> ARASize>,
        pub read_bytes_from_archive:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARASize, ARASize, *mut u8) -> ARABool>,
        pub write_bytes_to_archive:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARASize, ARASize, *const u8) -> ARABool>,
        pub notify_document_archiving_progress: Option<unsafe extern "C" fn(HostRef, f32)>,
        pub notify_document_unarchiving_progress: Option<unsafe extern "C" fn(HostRef, f32)>,
        pub get_document_archive_id:
            Option<unsafe extern "C" fn(HostRef, HostRef) -> ARAPersistentID>,
    }
}

ara_struct! {
    pub struct ARAContentAccessControllerInterface {
        pub struct_size: ARASize,
        pub is_musical_context_content_available:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARAContentType) -> ARABool>,
        pub get_musical_context_content_grade:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARAContentType) -> ARAContentGrade>,
        pub create_musical_context_content_reader: Option<
            unsafe extern "C" fn(
                HostRef,
                HostRef,
                ARAContentType,
                *const ARAContentTimeRange,
            ) -> HostRef,
        >,
        pub is_audio_source_content_available:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARAContentType) -> ARABool>,
        pub get_audio_source_content_grade:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARAContentType) -> ARAContentGrade>,
        pub create_audio_source_content_reader: Option<
            unsafe extern "C" fn(
                HostRef,
                HostRef,
                ARAContentType,
                *const ARAContentTimeRange,
            ) -> HostRef,
        >,
        pub get_content_reader_event_count: Option<unsafe extern "C" fn(HostRef, HostRef) -> i32>,
        pub get_content_reader_data_for_event:
            Option<unsafe extern "C" fn(HostRef, HostRef, i32) -> *const c_void>,
        pub destroy_content_reader: Option<unsafe extern "C" fn(HostRef, HostRef)>,
    }
}

ara_struct! {
    pub struct ARAModelUpdateControllerInterface {
        pub struct_size: ARASize,
        pub notify_audio_source_analysis_progress:
            Option<unsafe extern "C" fn(HostRef, HostRef, ARAAnalysisProgressState, f32)>,
        pub notify_audio_source_content_changed: Option<
            unsafe extern "C" fn(HostRef, HostRef, *const ARAContentTimeRange, ARAContentUpdateFlags),
        >,
        pub notify_audio_modification_content_changed: Option<
            unsafe extern "C" fn(HostRef, HostRef, *const ARAContentTimeRange, ARAContentUpdateFlags),
        >,
        pub notify_playback_region_content_changed: Option<
            unsafe extern "C" fn(HostRef, HostRef, *const ARAContentTimeRange, ARAContentUpdateFlags),
        >,
        /// ARA 2.3.
        pub notify_document_data_changed: Option<unsafe extern "C" fn(HostRef)>,
    }
}

ara_struct! {
    pub struct ARAPlaybackControllerInterface {
        pub struct_size: ARASize,
        pub request_start_playback: Option<unsafe extern "C" fn(HostRef)>,
        pub request_stop_playback: Option<unsafe extern "C" fn(HostRef)>,
        pub request_set_playback_position: Option<unsafe extern "C" fn(HostRef, ARATimePosition)>,
        pub request_set_cycle_range:
            Option<unsafe extern "C" fn(HostRef, ARATimePosition, ARATimeDuration)>,
        pub request_enable_cycle: Option<unsafe extern "C" fn(HostRef, ARABool)>,
    }
}

ara_struct! {
    pub struct ARADocumentControllerHostInstance {
        pub struct_size: ARASize,
        pub audio_access_controller_host_ref: HostRef,
        pub audio_access_controller_interface: *const ARAAudioAccessControllerInterface,
        pub archiving_controller_host_ref: HostRef,
        pub archiving_controller_interface: *const ARAArchivingControllerInterface,
        pub content_access_controller_host_ref: HostRef,
        pub content_access_controller_interface: *const ARAContentAccessControllerInterface,
        pub model_update_controller_host_ref: HostRef,
        pub model_update_controller_interface: *const ARAModelUpdateControllerInterface,
        pub playback_controller_host_ref: HostRef,
        pub playback_controller_interface: *const ARAPlaybackControllerInterface,
    }
}

// ---------------------------------------------------------------------------
// Plug-in side: factory and document controller
// ---------------------------------------------------------------------------

ara_struct! {
    pub struct ARARestoreObjectsFilter {
        pub struct_size: ARASize,
        pub document_data: ARABool,
        pub audio_source_ids_count: ARASize,
        pub audio_source_archive_ids: *const ARAPersistentID,
        pub audio_source_current_ids: *const ARAPersistentID,
        pub audio_modification_ids_count: ARASize,
        pub audio_modification_archive_ids: *const ARAPersistentID,
        pub audio_modification_current_ids: *const ARAPersistentID,
    }
}

ara_struct! {
    pub struct ARAStoreObjectsFilter {
        pub struct_size: ARASize,
        pub document_data: ARABool,
        pub audio_source_refs_count: ARASize,
        pub audio_source_refs: *const ARAAudioSourceRef,
        pub audio_modification_refs_count: ARASize,
        pub audio_modification_refs: *const ARAAudioModificationRef,
    }
}

type Dc = ARADocumentControllerRef;
type Range = *const ARAContentTimeRange;

ara_struct! {
    pub struct ARADocumentControllerInterface {
        pub struct_size: ARASize,
        pub destroy_document_controller: Option<unsafe extern "C" fn(Dc)>,
        pub get_factory: Option<unsafe extern "C" fn(Dc) -> *const ARAFactory>,
        pub begin_editing: Option<unsafe extern "C" fn(Dc)>,
        pub end_editing: Option<unsafe extern "C" fn(Dc)>,
        pub notify_model_updates: Option<unsafe extern "C" fn(Dc)>,
        pub begin_restoring_document_from_archive: Option<unsafe extern "C" fn(Dc, HostRef) -> ARABool>,
        pub end_restoring_document_from_archive: Option<unsafe extern "C" fn(Dc, HostRef) -> ARABool>,
        pub store_document_to_archive: Option<unsafe extern "C" fn(Dc, HostRef) -> ARABool>,
        pub update_document_properties: Option<unsafe extern "C" fn(Dc, *const ARADocumentProperties)>,
        pub create_musical_context: Option<
            unsafe extern "C" fn(Dc, HostRef, *const ARAMusicalContextProperties) -> ARAMusicalContextRef,
        >,
        pub update_musical_context_properties:
            Option<unsafe extern "C" fn(Dc, ARAMusicalContextRef, *const ARAMusicalContextProperties)>,
        pub update_musical_context_content:
            Option<unsafe extern "C" fn(Dc, ARAMusicalContextRef, Range, ARAContentUpdateFlags)>,
        pub destroy_musical_context: Option<unsafe extern "C" fn(Dc, ARAMusicalContextRef)>,
        pub create_audio_source: Option<
            unsafe extern "C" fn(Dc, HostRef, *const ARAAudioSourceProperties) -> ARAAudioSourceRef,
        >,
        pub update_audio_source_properties:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, *const ARAAudioSourceProperties)>,
        pub update_audio_source_content:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, Range, ARAContentUpdateFlags)>,
        pub enable_audio_source_samples_access:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARABool)>,
        pub deactivate_audio_source_for_undo_history:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARABool)>,
        pub destroy_audio_source: Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef)>,
        pub create_audio_modification: Option<
            unsafe extern "C" fn(
                Dc,
                ARAAudioSourceRef,
                HostRef,
                *const ARAAudioModificationProperties,
            ) -> ARAAudioModificationRef,
        >,
        pub clone_audio_modification: Option<
            unsafe extern "C" fn(
                Dc,
                ARAAudioModificationRef,
                HostRef,
                *const ARAAudioModificationProperties,
            ) -> ARAAudioModificationRef,
        >,
        pub update_audio_modification_properties: Option<
            unsafe extern "C" fn(Dc, ARAAudioModificationRef, *const ARAAudioModificationProperties),
        >,
        pub deactivate_audio_modification_for_undo_history:
            Option<unsafe extern "C" fn(Dc, ARAAudioModificationRef, ARABool)>,
        pub destroy_audio_modification: Option<unsafe extern "C" fn(Dc, ARAAudioModificationRef)>,
        pub create_playback_region: Option<
            unsafe extern "C" fn(
                Dc,
                ARAAudioModificationRef,
                HostRef,
                *const ARAPlaybackRegionProperties,
            ) -> ARAPlaybackRegionRef,
        >,
        pub update_playback_region_properties:
            Option<unsafe extern "C" fn(Dc, ARAPlaybackRegionRef, *const ARAPlaybackRegionProperties)>,
        pub destroy_playback_region: Option<unsafe extern "C" fn(Dc, ARAPlaybackRegionRef)>,
        pub is_audio_source_content_available:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARAContentType) -> ARABool>,
        pub is_audio_source_content_analysis_incomplete:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARAContentType) -> ARABool>,
        pub request_audio_source_content_analysis:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARASize, *const ARAContentType)>,
        pub get_audio_source_content_grade:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARAContentType) -> ARAContentGrade>,
        pub create_audio_source_content_reader: Option<
            unsafe extern "C" fn(Dc, ARAAudioSourceRef, ARAContentType, Range) -> ARAContentReaderRef,
        >,
        pub is_audio_modification_content_available:
            Option<unsafe extern "C" fn(Dc, ARAAudioModificationRef, ARAContentType) -> ARABool>,
        pub get_audio_modification_content_grade: Option<
            unsafe extern "C" fn(Dc, ARAAudioModificationRef, ARAContentType) -> ARAContentGrade,
        >,
        pub create_audio_modification_content_reader: Option<
            unsafe extern "C" fn(
                Dc,
                ARAAudioModificationRef,
                ARAContentType,
                Range,
            ) -> ARAContentReaderRef,
        >,
        pub is_playback_region_content_available:
            Option<unsafe extern "C" fn(Dc, ARAPlaybackRegionRef, ARAContentType) -> ARABool>,
        pub get_playback_region_content_grade:
            Option<unsafe extern "C" fn(Dc, ARAPlaybackRegionRef, ARAContentType) -> ARAContentGrade>,
        pub create_playback_region_content_reader: Option<
            unsafe extern "C" fn(Dc, ARAPlaybackRegionRef, ARAContentType, Range) -> ARAContentReaderRef,
        >,
        pub get_content_reader_event_count: Option<unsafe extern "C" fn(Dc, ARAContentReaderRef) -> i32>,
        pub get_content_reader_data_for_event:
            Option<unsafe extern "C" fn(Dc, ARAContentReaderRef, i32) -> *const c_void>,
        pub destroy_content_reader: Option<unsafe extern "C" fn(Dc, ARAContentReaderRef)>,
        pub create_region_sequence: Option<
            unsafe extern "C" fn(Dc, HostRef, *const ARARegionSequenceProperties) -> ARARegionSequenceRef,
        >,
        pub update_region_sequence_properties:
            Option<unsafe extern "C" fn(Dc, ARARegionSequenceRef, *const ARARegionSequenceProperties)>,
        pub destroy_region_sequence: Option<unsafe extern "C" fn(Dc, ARARegionSequenceRef)>,
        pub get_playback_region_head_and_tail_time: Option<
            unsafe extern "C" fn(Dc, ARAPlaybackRegionRef, *mut ARATimeDuration, *mut ARATimeDuration),
        >,
        pub restore_objects_from_archive:
            Option<unsafe extern "C" fn(Dc, HostRef, *const ARARestoreObjectsFilter) -> ARABool>,
        pub store_objects_to_archive:
            Option<unsafe extern "C" fn(Dc, HostRef, *const ARAStoreObjectsFilter) -> ARABool>,
        pub get_processing_algorithms_count: Option<unsafe extern "C" fn(Dc) -> i32>,
        pub get_processing_algorithm_properties: Option<unsafe extern "C" fn(Dc, i32) -> *const c_void>,
        pub get_processing_algorithm_for_audio_source:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef) -> i32>,
        pub request_processing_algorithm_for_audio_source:
            Option<unsafe extern "C" fn(Dc, ARAAudioSourceRef, i32)>,
        pub is_licensed_for_capabilities: Option<
            unsafe extern "C" fn(
                Dc,
                ARABool,
                ARASize,
                *const ARAContentType,
                ARAPlaybackTransformationFlags,
            ) -> ARABool,
        >,
        pub store_audio_source_to_audio_file_chunk: Option<
            unsafe extern "C" fn(
                Dc,
                HostRef,
                ARAAudioSourceRef,
                *mut ARAPersistentID,
                *mut ARABool,
            ) -> ARABool,
        >,
        pub is_audio_modification_preserving_audio_source_signal:
            Option<unsafe extern "C" fn(Dc, ARAAudioModificationRef) -> ARABool>,
    }
}

ara_struct! {
    pub struct ARADocumentControllerInstance {
        pub struct_size: ARASize,
        pub document_controller_ref: ARADocumentControllerRef,
        pub document_controller_interface: *const ARADocumentControllerInterface,
    }
}

ara_struct! {
    pub struct ARAInterfaceConfiguration {
        pub struct_size: ARASize,
        pub desired_api_generation: ARAAPIGeneration,
        pub assert_function_address: *mut ARAAssertFunction,
    }
}

ara_struct! {
    pub struct ARAFactory {
        pub struct_size: ARASize,
        pub lowest_supported_api_generation: ARAAPIGeneration,
        pub highest_supported_api_generation: ARAAPIGeneration,
        pub factory_id: ARAPersistentID,
        pub initialize_ara_with_configuration:
            Option<unsafe extern "C" fn(*const ARAInterfaceConfiguration)>,
        pub uninitialize_ara: Option<unsafe extern "C" fn()>,
        pub plug_in_name: ARAUtf8String,
        pub manufacturer_name: ARAUtf8String,
        pub information_url: ARAUtf8String,
        pub version: ARAUtf8String,
        pub create_document_controller_with_document: Option<
            unsafe extern "C" fn(
                *const ARADocumentControllerHostInstance,
                *const ARADocumentProperties,
            ) -> *const ARADocumentControllerInstance,
        >,
        pub document_archive_id: ARAPersistentID,
        pub compatible_document_archive_ids_count: ARASize,
        pub compatible_document_archive_ids: *const ARAPersistentID,
        pub analyzeable_content_types_count: ARASize,
        pub analyzeable_content_types: *const ARAContentType,
        pub supported_playback_transformation_flags: ARAPlaybackTransformationFlags,
        pub supports_storing_audio_file_chunks: ARABool,
    }
}

// ---------------------------------------------------------------------------
// Plug-in extension (per companion plug-in instance)
// ---------------------------------------------------------------------------

ara_struct! {
    pub struct ARAPlaybackRendererInterface {
        pub struct_size: ARASize,
        pub add_playback_region: Option<unsafe extern "C" fn(ARAPlaybackRendererRef, ARAPlaybackRegionRef)>,
        pub remove_playback_region:
            Option<unsafe extern "C" fn(ARAPlaybackRendererRef, ARAPlaybackRegionRef)>,
    }
}

ara_struct! {
    pub struct ARAEditorRendererInterface {
        pub struct_size: ARASize,
        pub add_playback_region: Option<unsafe extern "C" fn(ARAEditorRendererRef, ARAPlaybackRegionRef)>,
        pub remove_playback_region:
            Option<unsafe extern "C" fn(ARAEditorRendererRef, ARAPlaybackRegionRef)>,
        pub add_region_sequence: Option<unsafe extern "C" fn(ARAEditorRendererRef, ARARegionSequenceRef)>,
        pub remove_region_sequence:
            Option<unsafe extern "C" fn(ARAEditorRendererRef, ARARegionSequenceRef)>,
    }
}

ara_struct! {
    pub struct ARAViewSelection {
        pub struct_size: ARASize,
        pub playback_region_refs_count: ARASize,
        pub playback_region_refs: *const ARAPlaybackRegionRef,
        pub region_sequence_refs_count: ARASize,
        pub region_sequence_refs: *const ARARegionSequenceRef,
        pub time_range: *const ARAContentTimeRange,
    }
}

ara_struct! {
    pub struct ARAEditorViewInterface {
        pub struct_size: ARASize,
        pub notify_selection: Option<unsafe extern "C" fn(ARAEditorViewRef, *const ARAViewSelection)>,
        pub notify_hide_region_sequences:
            Option<unsafe extern "C" fn(ARAEditorViewRef, ARASize, *const ARARegionSequenceRef)>,
    }
}

ara_struct! {
    pub struct ARAPlugInExtensionInstance {
        pub struct_size: ARASize,
        pub plug_in_extension_ref: ARAPlugInExtensionRef,
        pub plug_in_extension_interface: *const c_void,
        pub playback_renderer_ref: ARAPlaybackRendererRef,
        pub playback_renderer_interface: *const ARAPlaybackRendererInterface,
        pub editor_renderer_ref: ARAEditorRendererRef,
        pub editor_renderer_interface: *const ARAEditorRendererInterface,
        pub editor_view_ref: ARAEditorViewRef,
        pub editor_view_interface: *const ARAEditorViewInterface,
    }
}

/// Whether a struct whose first field reports `struct_size` holds the
/// field that ends at `end` (offset plus size): the header's
/// `ARA_IMPLEMENTS_FIELD`.
pub const fn implements(struct_size: ARASize, end: usize) -> bool {
    struct_size >= end
}

/// The end offset of `$field` in `$ty` (`ARA_IMPLEMENTED_STRUCT_SIZE`).
#[macro_export]
macro_rules! field_end {
    ($ty:ty, $field:ident) => {{
        let u = ::core::mem::MaybeUninit::<$ty>::uninit();
        let base = u.as_ptr();
        // SAFETY: only the field's address is taken, never read.
        let field = unsafe { ::core::ptr::addr_of!((*base).$field) };
        (field as usize - base as usize) + $crate::size_of_pointee(field)
    }};
}

#[doc(hidden)]
pub const fn size_of_pointee<T>(_: *const T) -> usize {
    core::mem::size_of::<T>()
}

// ---------------------------------------------------------------------------
// VST3 companion API (ARAVST3.h)
// ---------------------------------------------------------------------------

/// Class category of the factory class that hands out the ARA factory.
pub const MAIN_FACTORY_CLASS: &str = "ARA Main Factory Class";

pub const IID_IMAIN_FACTORY: Tuid = make_tuid(0xDB2A1669, 0xFAFD42A5, 0xA82F864F, 0x7B6872EA);
pub const IID_IPLUGIN_ENTRY_POINT: Tuid = make_tuid(0x12814E54, 0xA1CE4076, 0x82B96813, 0x16950BD6);
pub const IID_IPLUGIN_ENTRY_POINT2: Tuid =
    make_tuid(0xCD9A5913, 0xC9EB46D7, 0x96CA53AD, 0xD1DB89F5);

/// `ARA::IMainFactory`.
#[repr(C)]
pub struct IMainFactoryVtbl {
    pub query_interface: unsafe extern "C" fn(*mut FUnknown, *const Tuid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub release: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub get_factory: unsafe extern "C" fn(*mut FUnknown) -> *const ARAFactory,
}

/// `ARA::IPlugInEntryPoint`.
#[repr(C)]
pub struct IPlugInEntryPointVtbl {
    pub query_interface: unsafe extern "C" fn(*mut FUnknown, *const Tuid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub release: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub get_factory: unsafe extern "C" fn(*mut FUnknown) -> *const ARAFactory,
    pub bind_to_document_controller: unsafe extern "C" fn(
        *mut FUnknown,
        ARADocumentControllerRef,
    ) -> *const ARAPlugInExtensionInstance,
}

/// `ARA::IPlugInEntryPoint2`.
#[repr(C)]
pub struct IPlugInEntryPoint2Vtbl {
    pub query_interface: unsafe extern "C" fn(*mut FUnknown, *const Tuid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub release: unsafe extern "C" fn(*mut FUnknown) -> u32,
    pub bind_to_document_controller_with_roles:
        unsafe extern "C" fn(
            *mut FUnknown,
            ARADocumentControllerRef,
            ARAPlugInInstanceRoleFlags,
            ARAPlugInInstanceRoleFlags,
        ) -> *const ARAPlugInExtensionInstance,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    /// Sizes from the header's layout rules on arm64 (pack 8, natural):
    /// a pointer and size_t are 8 bytes, ARABool and enums 4.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn struct_sizes_match_the_header_on_arm64() {
        assert_eq!(size_of::<ARAAudioSourceProperties>(), 64);
        assert_eq!(size_of::<ARAPlaybackRegionProperties>(), 80);
        assert_eq!(size_of::<ARADocumentControllerHostInstance>(), 88);
        assert_eq!(size_of::<ARAPlugInExtensionInstance>(), 72);
        assert_eq!(size_of::<ARAFactory>(), 128);
        assert_eq!(size_of::<ARAContentTempoEntry>(), 16);
        assert_eq!(size_of::<ARAContentBarSignature>(), 16);
        assert_eq!(size_of::<ARAModelUpdateControllerInterface>(), 48);
        // 54 function pointers after struct_size.
        assert_eq!(size_of::<ARADocumentControllerInterface>(), 8 * 55);
    }

    #[test]
    fn field_ends_follow_the_layout() {
        assert_eq!(
            field_end!(ARADocumentProperties, name),
            size_of::<ARADocumentProperties>()
        );
        let min = field_end!(ARAPlugInExtensionInstance, editor_view_interface);
        assert_eq!(min, size_of::<ARAPlugInExtensionInstance>());
    }
}

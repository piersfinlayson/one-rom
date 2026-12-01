// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Conformance scenarios: does the device obey the RBCP specification?
//!
//! The oracle is the specification, not this device's implementation of it.
//! Each scenario names the section it asserts, and asserts what that section
//! requires — so a scenario failing means either the device is wrong or the
//! specification has changed, and both are worth knowing.
//!
//! One module per specification section.

use crate::Scenario;

// `aux.rs` is not a filename Windows can hold - AUX is a reserved device
// name there, with any extension, so a checkout of this branch failed
// outright.  The module keeps its name, which every `aux::` reference and
// the scenario names depend on, and only the file moves.
#[path = "aux_group.rs"]
pub mod aux;
pub mod command_page;
pub mod control;
pub mod framing;
pub mod knock;
pub mod led;
pub mod modify;
pub mod nv_storage;
pub mod pipes;
pub mod processing_sequence;
pub mod read_group;
pub mod reset;
pub mod ring;
pub mod rom_types;
pub mod served_slot;
pub mod slots;

pub static SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "conformance.knock.required_before_command",
        spec_ref: "Session Initiation — The Knock",
        run: knock::required_before_command,
    },
    Scenario {
        name: "conformance.knock.partial_does_not_open",
        spec_ref: "Session Initiation — The Knock",
        run: knock::partial_does_not_open,
    },
    Scenario {
        name: "conformance.knock.must_be_contiguous",
        spec_ref: "Session Initiation — The Knock",
        run: knock::must_be_contiguous,
    },
    Scenario {
        name: "conformance.knock.required_after_exit",
        spec_ref: "Session Initiation — The Knock (re-entry after exit)",
        run: knock::required_after_exit,
    },
    Scenario {
        name: "conformance.framing.arguments_are_consumed",
        spec_ref: "Command Framing",
        run: framing::arguments_are_consumed,
    },
    Scenario {
        name: "conformance.framing.knock_not_seen_during_argument_collection",
        spec_ref: "Command Framing — Command Mode Constraint",
        run: framing::knock_not_seen_during_argument_collection,
    },
    Scenario {
        name: "conformance.framing.desync_recovers_within_ten_reads",
        spec_ref: "Command Framing — Command Mode Constraint",
        run: framing::desync_recovers_within_ten_reads,
    },
    Scenario {
        name: "conformance.framing.unknown_group_consumes_no_arguments",
        spec_ref: "Command Framing — Unknown GROUP and CMD",
        run: framing::unknown_group_consumes_no_arguments,
    },
    Scenario {
        name: "conformance.framing.unknown_cmd_consumes_no_arguments",
        spec_ref: "Command Framing — Unknown GROUP and CMD",
        run: framing::unknown_cmd_consumes_no_arguments,
    },
    Scenario {
        name: "conformance.framing.unknown_cmd_in_every_group_consumes_no_arguments",
        spec_ref: "Command Framing — Unknown GROUP and CMD",
        run: framing::unknown_cmd_in_every_group_consumes_no_arguments,
    },
    Scenario {
        name: "conformance.framing.discovery_commands_take_no_arguments",
        spec_ref: "Command Framing — Unknown GROUP and CMD (zero-argument discovery)",
        run: framing::discovery_commands_take_no_arguments,
    },
    Scenario {
        name: "conformance.command_page.off_page_knock_and_command_are_filtered",
        spec_ref: "Command-Response Mode — Command Page",
        run: command_page::off_page_knock_and_command_are_filtered,
    },
    Scenario {
        name: "conformance.command_page.the_configured_page_is_the_one_filtered_on",
        spec_ref: "Command-Response Mode — Command Page; Group 0x00 — ENTER_CMD_RESP (A0/A1)",
        run: command_page::the_configured_page_is_the_one_filtered_on,
    },
    Scenario {
        name: "conformance.control.exit_silent_writes_no_response_header",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_SILENT",
        run: control::exit_silent_writes_no_response_header,
    },
    Scenario {
        name: "conformance.control.switch_and_exit_writes_no_response_header",
        spec_ref: "Group 0x00 — SWITCH_AND_EXIT",
        run: control::switch_and_exit_writes_no_response_header,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO",
        run: read_group::get_boot_slot_info,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info_unchanged_by_a_load",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO (the fields describe the boot)",
        run: read_group::get_boot_slot_info_unchanged_by_a_load,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info_from_the_entry_arguments",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO (the boot slot in the entry arguments)",
        run: read_group::get_boot_slot_info_from_the_entry_arguments,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info_without_the_boot_slot_flag",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO (firmware without the boot slot flag)",
        run: read_group::get_boot_slot_info_without_the_boot_slot_flag,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info_none_booted",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO (0xFF where it loaded none)",
        run: read_group::get_boot_slot_info_none_booted,
    },
    Scenario {
        name: "conformance.read_group.get_boot_slot_info_plugin_booted",
        spec_ref: "Group 0x01 — GET_BOOT_SLOT_INFO (0xFF where it does not know)",
        run: read_group::get_boot_slot_info_plugin_booted,
    },
    Scenario {
        name: "conformance.served_slot.a_session_keeps_the_slot_recorded",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (a session doesn't change the slot recorded)",
        run: served_slot::a_session_keeps_the_slot_recorded,
    },
    Scenario {
        name: "conformance.served_slot.switch_in_a_session_records_the_slot_loaded",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SWITCH_SLOT in a session)",
        run: served_slot::switch_in_a_session_records_the_slot_loaded,
    },
    Scenario {
        name: "conformance.served_slot.load_in_a_session_records_the_slot",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (LOAD_SLOT in a session)",
        run: served_slot::load_in_a_session_records_the_slot,
    },
    Scenario {
        name: "conformance.served_slot.poke_in_a_session_records_none",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SLOT_POKE in a session)",
        run: served_slot::poke_in_a_session_records_none,
    },
    Scenario {
        name: "conformance.served_slot.switch_without_a_record_records_none",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SWITCH_SLOT to a RAM slot never loaded)",
        run: served_slot::switch_without_a_record_records_none,
    },
    Scenario {
        name: "conformance.served_slot.load_and_exit_records_the_slot",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (LOAD_AND_EXIT into the RAM slot served)",
        run: served_slot::load_and_exit_records_the_slot,
    },
    Scenario {
        name: "conformance.served_slot.switch_and_exit_records_the_slot_loaded",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SWITCH_AND_EXIT to the RAM slot loaded)",
        run: served_slot::switch_and_exit_records_the_slot_loaded,
    },
    Scenario {
        name: "conformance.served_slot.load_fails_a_mismatched_slot",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (LOAD_SLOT of a slot served differently)",
        run: served_slot::load_fails_a_mismatched_slot,
    },
    Scenario {
        name: "conformance.served_slot.load_and_exit_fails_a_mismatched_slot",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (LOAD_AND_EXIT of a slot served differently)",
        run: served_slot::load_and_exit_fails_a_mismatched_slot,
    },
    Scenario {
        name: "conformance.served_slot.poke_records_none",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SLOT_POKE to the RAM slot served)",
        run: served_slot::poke_records_none,
    },
    Scenario {
        name: "conformance.served_slot.poke_all_byte_records_none",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SLOT_POKE_ALL_BYTE to the RAM slot served)",
        run: served_slot::poke_all_byte_records_none,
    },
    Scenario {
        name: "conformance.served_slot.poke_clears_the_record",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SLOT_POKE to the RAM slot loaded)",
        run: served_slot::poke_clears_the_record,
    },
    Scenario {
        name: "conformance.served_slot.poke_all_byte_clears_the_record",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (SLOT_POKE_ALL_BYTE to the RAM slot loaded)",
        run: served_slot::poke_all_byte_clears_the_record,
    },
    Scenario {
        name: "conformance.served_slot.an_outside_change_keeps_the_record",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (another plugin records a slot)",
        run: served_slot::an_outside_change_keeps_the_record,
    },
    Scenario {
        name: "conformance.served_slot.an_outside_change_on_the_slot_served_keeps_the_record",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (another plugin records a slot for the RAM slot served)",
        run: served_slot::an_outside_change_on_the_slot_served_keeps_the_record,
    },
    Scenario {
        name: "conformance.served_slot.nv_staging_clears_the_record",
        spec_ref: "Group 0x01 — GET_SERVED_SLOT_INFO (NV_POKE_BEGIN staging in the RAM slot loaded)",
        run: served_slot::nv_staging_clears_the_record,
    },
    Scenario {
        name: "conformance.control.load_and_exit_slot_aa_loads_nothing_but_exits",
        spec_ref: "Group 0x00 — LOAD_AND_EXIT (a slot argument of 0xAA)",
        run: control::load_and_exit_slot_aa_loads_nothing_but_exits,
    },
    Scenario {
        name: "conformance.control.reboot_normal",
        spec_ref: "Group 0x00 — REBOOT",
        run: control::reboot_normal,
    },
    Scenario {
        name: "conformance.control.reboot_bootloader",
        spec_ref: "Group 0x00 — REBOOT",
        run: control::reboot_bootloader,
    },
    Scenario {
        name: "conformance.control.reboot_fails_when_the_reboot_does",
        spec_ref: "Group 0x00 — REBOOT",
        run: control::reboot_fails_when_the_reboot_does,
    },
    Scenario {
        name: "conformance.control.reboot_in_command_mode",
        spec_ref: "Group 0x00 — REBOOT",
        run: control::reboot_in_command_mode,
    },
    Scenario {
        name: "conformance.control.reboot_fails_for_invalid_arguments",
        spec_ref: "Group 0x00 — REBOOT; Reboot Modes",
        run: control::reboot_fails_for_invalid_arguments,
    },
    Scenario {
        name: "conformance.control.restore_not_valid_in_command_mode",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_RESTORE (not supported in command mode)",
        run: control::restore_not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.control.load_and_exit_writes_no_response_header",
        spec_ref: "Group 0x00 — LOAD_AND_EXIT",
        run: control::load_and_exit_writes_no_response_header,
    },
    Scenario {
        name: "conformance.control.load_and_exit_restores_the_back_channel",
        spec_ref: "Group 0x00 — LOAD_AND_EXIT (restores the bytes the region occupies)",
        run: control::load_and_exit_restores_the_back_channel,
    },
    Scenario {
        name: "conformance.control.exit_restore_writes_the_hosts_bytes",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_RESTORE",
        run: control::exit_restore_writes_the_hosts_bytes,
    },
    Scenario {
        name: "conformance.control.exit_restore_writes_only_count_bytes",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_RESTORE (count bytes from A0 onwards)",
        run: control::exit_restore_writes_only_count_bytes,
    },
    Scenario {
        name: "conformance.control.exit_restore_rejects_count_out_of_range",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_RESTORE (count outside 1 to 8)",
        run: control::exit_restore_rejects_count_out_of_range,
    },
    Scenario {
        name: "conformance.control.enter_discards_unaligned_back_channel",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (back-channel start must be 4-byte aligned)",
        run: control::enter_discards_unaligned_back_channel,
    },
    Scenario {
        name: "conformance.control.enter_discards_out_of_range_command_page",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (command page out of range for the ROM served)",
        run: control::enter_discards_out_of_range_command_page,
    },
    Scenario {
        name: "conformance.control.enter_discards_a_page_past_the_served_rom",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (command page out of range for the ROM served)",
        run: control::enter_discards_a_page_past_the_served_rom,
    },
    Scenario {
        name: "conformance.control.enter_discards_complete_of_aa",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (neither A7 nor A8 may be 0xAA)",
        run: control::enter_discards_complete_of_aa,
    },
    Scenario {
        name: "conformance.control.enter_discards_status_ok_of_aa",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (neither A7 nor A8 may be 0xAA)",
        run: control::enter_discards_status_ok_of_aa,
    },
    Scenario {
        name: "conformance.control.enter_discards_a_back_channel_too_small_for_the_header",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP; Command-Response Mode — Response Header",
        run: control::enter_discards_a_back_channel_too_small_for_the_header,
    },
    Scenario {
        name: "conformance.control.enter_discards_a_start_with_no_room_for_the_header",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (a start leaving no room for the header is discarded)",
        run: control::enter_discards_a_start_with_no_room_for_the_header,
    },
    Scenario {
        name: "conformance.control.enter_fails_when_back_channel_exceeds_slot",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (size exceeding the RAM slot returns failure)",
        run: control::enter_fails_when_back_channel_exceeds_slot,
    },
    Scenario {
        name: "conformance.control.enter_fails_when_already_in_command_response_mode",
        spec_ref: "Group 0x00 — ENTER_CMD_RESP (not supported in command-response mode)",
        run: control::enter_fails_when_already_in_command_response_mode,
    },
    Scenario {
        name: "conformance.control.exit_ack_completes_processing_sequence",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_ACK; Command Processing Sequence",
        run: control::exit_ack_completes_processing_sequence,
    },
    Scenario {
        name: "conformance.control.exit_ack_stops_maintaining_back_channel",
        spec_ref: "Group 0x00 — EXIT_CMD_RESP_ACK (back-channel no longer maintained)",
        run: control::exit_ack_stops_maintaining_back_channel,
    },
    Scenario {
        name: "conformance.control.switch_and_exit_slot_aa_still_exits",
        spec_ref: "Group 0x00 — SWITCH_AND_EXIT (A0 of 0xAA: the exit DOES complete)",
        run: control::switch_and_exit_slot_aa_still_exits,
    },
    Scenario {
        name: "conformance.control.switch_and_exit_slot_aa_does_not_switch",
        spec_ref: "Group 0x00 — SWITCH_AND_EXIT (A0 of 0xAA: the slot is NOT switched)",
        run: control::switch_and_exit_slot_aa_does_not_switch,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_count",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_COUNT; GET_FLASH_SLOT_COUNT Response Format",
        run: read_group::get_flash_slot_count,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_INFO; GET_FLASH_SLOT_INFO Response Format",
        run: read_group::get_flash_slot_info,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_rejects_slot_aa",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_INFO (A0 of 0xAA is invalid and rejected)",
        run: read_group::get_flash_slot_info_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_needs_room_for_a_record",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_INFO (sufficient space)",
        run: read_group::get_flash_slot_info_needs_room_for_a_record,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_all",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_INFO_ALL; GET_FLASH_SLOT_INFO_ALL Response Format",
        run: read_group::get_flash_slot_info_all,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_all_partial_record",
        spec_ref: "GET_FLASH_SLOT_INFO_ALL Response Format — Preamble, Records",
        run: read_group::get_flash_slot_info_all_partial_record,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_all_one_byte_partial",
        spec_ref: "GET_FLASH_SLOT_INFO_ALL Response Format — Records (one-byte partial)",
        run: read_group::get_flash_slot_info_all_one_byte_partial,
    },
    Scenario {
        name: "conformance.read.get_ram_slot_info_all",
        spec_ref: "Group 0x01 — GET_RAM_SLOT_INFO_ALL; GET_RAM_SLOT_INFO Response Format",
        run: read_group::get_ram_slot_info_all,
    },
    Scenario {
        name: "conformance.read.get_device_type",
        spec_ref: "Group 0x01 — GET_DEVICE_TYPE; GET_DEVICE_TYPE Response Format",
        run: read_group::get_device_type,
    },
    Scenario {
        name: "conformance.read.get_device_version",
        spec_ref: "Group 0x01 — GET_DEVICE_VERSION; GET_DEVICE_VERSION Response Format",
        run: read_group::get_device_version,
    },
    Scenario {
        name: "conformance.read.get_protocol_version",
        spec_ref: "Group 0x01 — GET_PROTOCOL_VERSION; Versioning and Compatibility",
        run: read_group::get_protocol_version,
    },
    Scenario {
        name: "conformance.read.slot_peek",
        spec_ref: "Group 0x01 — SLOT_PEEK",
        run: read_group::slot_peek,
    },
    Scenario {
        name: "conformance.read.slot_peek_count_zero_is_256",
        spec_ref: "Group 0x01 — SLOT_PEEK (a count of zero indicates 256 bytes)",
        run: read_group::slot_peek_count_zero_is_256,
    },
    Scenario {
        name: "conformance.read.slot_peek_exceeding_data_section_fails",
        spec_ref: "Group 0x01 — SLOT_PEEK (insufficient space in the response data section)",
        run: read_group::slot_peek_exceeding_data_section_fails,
    },
    Scenario {
        name: "conformance.read.slot_peek_rejects_slot_aa",
        spec_ref: "Group 0x01 — SLOT_PEEK (A4 of 0xAA is invalid and rejected)",
        run: read_group::slot_peek_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.read.slot_peek_rejects_a_range_past_the_slot_end",
        spec_ref: "Group 0x01 — SLOT_PEEK (the address range specified is outside the slot)",
        run: read_group::slot_peek_rejects_a_range_past_the_slot_end,
    },
    Scenario {
        name: "conformance.read.get_device_type_is_clamped_to_the_data_section",
        spec_ref: "Command-Response Mode — Response Data Section; GET_DEVICE_TYPE",
        run: read_group::get_device_type_is_clamped_to_the_data_section,
    },
    Scenario {
        name: "conformance.read.get_flash_slot_info_all_below_the_preamble",
        spec_ref: "Group 0x01 — GET_FLASH_SLOT_INFO_ALL (data section under the preamble)",
        run: read_group::get_flash_slot_info_all_below_the_preamble,
    },
    Scenario {
        name: "conformance.read.no_boot_slots_without_metadata",
        spec_ref: "GET_BOOT_SLOT_INFO Response Format — 0xFF where the device does not know",
        run: read_group::no_boot_slots_without_metadata,
    },
    Scenario {
        name: "conformance.read.not_valid_in_command_mode",
        spec_ref: "Group 0x01 — Read (command-response mode only); Group 0x00 — EXIT_CMD_RESP_ACK",
        run: read_group::not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.read.command_mode_refusal_takes_its_arguments",
        spec_ref: "Command Mode Constraint — a refused command is framed like any other",
        run: read_group::command_mode_refusal_takes_its_arguments,
    },
    Scenario {
        name: "conformance.modify.slot_poke_in_both_modes",
        spec_ref: "Group 0x02 — SLOT_POKE",
        run: modify::slot_poke_in_both_modes,
    },
    Scenario {
        name: "conformance.modify.slot_poke_rejects_slot_aa",
        spec_ref: "Group 0x02 — SLOT_POKE (A4 of 0xAA is invalid and rejected)",
        run: modify::slot_poke_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.modify.slot_poke_patches_inactive_slot",
        spec_ref: "Group 0x02 — SLOT_POKE (the safe pattern for patching vectors)",
        run: modify::slot_poke_patches_inactive_slot,
    },
    Scenario {
        name: "conformance.modify.switch_slot_moves_the_back_channel",
        spec_ref: "Group 0x02 — SWITCH_SLOT; Command-Response Mode — Back-Channel Region",
        run: modify::switch_slot_moves_the_back_channel,
    },
    Scenario {
        name: "conformance.modify.switch_slot_in_command_mode",
        spec_ref: "Group 0x02 — Modify (valid in both modes); SWITCH_SLOT",
        run: modify::switch_slot_in_command_mode,
    },
    Scenario {
        name: "conformance.modify.switch_slot_rejects_slot_aa",
        spec_ref: "Group 0x02 — SWITCH_SLOT (A0 of 0xAA is invalid and rejected)",
        run: modify::switch_slot_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.modify.load_slot_copies_without_activating",
        spec_ref: "Group 0x02 — LOAD_SLOT",
        run: modify::load_slot_copies_without_activating,
    },
    Scenario {
        name: "conformance.modify.loading_the_active_slot_shows_no_third_value",
        spec_ref: "Group 0x02 — Loading the Active Slot",
        run: modify::loading_the_active_slot_shows_no_third_value,
    },
    Scenario {
        name: "conformance.modify.load_slot_rejects_slot_aa",
        spec_ref: "Group 0x02 — LOAD_SLOT (A0 or A1 of 0xAA is invalid and rejected)",
        run: modify::load_slot_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.modify.load_slot_rejects_an_absent_flash_slot",
        spec_ref: "Group 0x02 — LOAD_SLOT (the flash slot specified is invalid)",
        run: modify::load_slot_rejects_an_absent_flash_slot,
    },
    Scenario {
        name: "conformance.modify.slot_poke_all_byte_fills_the_slot",
        spec_ref: "Group 0x02 — SLOT_POKE_ALL_BYTE",
        run: modify::slot_poke_all_byte_fills_the_slot,
    },
    Scenario {
        name: "conformance.modify.slot_poke_all_byte_rejects_slot_aa",
        spec_ref: "Group 0x02 — SLOT_POKE_ALL_BYTE (A1 of 0xAA is invalid and rejected)",
        run: modify::slot_poke_all_byte_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.nv.get_nv_capability",
        spec_ref: "Group 0x03 — GET_NV_CAPABILITY; GET_NV_CAPABILITY Response Format",
        run: nv_storage::get_nv_capability,
    },
    Scenario {
        name: "conformance.nv.nv_capability_matches_behaviour",
        spec_ref: "Group 0x03 — GET_NV_CAPABILITY; NV_POKE_BEGIN",
        run: nv_storage::nv_capability_matches_behaviour,
    },
    Scenario {
        name: "conformance.nv.erased_storage_reads_as_ff",
        spec_ref: "Group 0x03 — NV Storage (initialized to 0xFF before first write)",
        run: nv_storage::erased_storage_reads_as_ff,
    },
    Scenario {
        name: "conformance.nv.nv_peek_reads_storage",
        spec_ref: "Group 0x03 — NV_PEEK; NV_PEEK Response Format",
        run: nv_storage::nv_peek_reads_storage,
    },
    Scenario {
        name: "conformance.nv.nv_peek_count_zero_is_256",
        spec_ref: "Group 0x03 — NV_PEEK (a count of zero indicates 256 bytes)",
        run: nv_storage::nv_peek_count_zero_is_256,
    },
    Scenario {
        name: "conformance.nv.nv_peek_rejects_location_msb_above_7f",
        spec_ref: "Group 0x03 — NV_PEEK (the location MSB must not exceed 0x7F)",
        run: nv_storage::nv_peek_rejects_location_msb_above_7f,
    },
    Scenario {
        name: "conformance.nv.nv_peek_beyond_storage_fails",
        spec_ref: "Group 0x03 — NV_PEEK (the requested range exceeds the NV storage size)",
        run: nv_storage::nv_peek_beyond_storage_fails,
    },
    Scenario {
        name: "conformance.nv.nv_peek_exceeding_data_section_fails",
        spec_ref: "Group 0x03 — NV_PEEK (insufficient space in the response data section)",
        run: nv_storage::nv_peek_exceeding_data_section_fails,
    },
    Scenario {
        name: "conformance.nv.nv_peek_and_slot_peek_read_different_stores",
        spec_ref: "Group 0x03 — NV_PEEK; Group 0x01 — SLOT_PEEK",
        run: nv_storage::nv_peek_and_slot_peek_read_different_stores,
    },
    Scenario {
        name: "conformance.nv.nv_poke_discard_abandons_the_transaction",
        spec_ref: "Group 0x03 — NV_POKE_BEGIN, NV_POKE, NV_POKE_DISCARD",
        run: nv_storage::nv_poke_discard_abandons_the_transaction,
    },
    Scenario {
        name: "conformance.nv.nv_poke_begin_rejects_a_second_transaction",
        spec_ref: "Group 0x03 — NV Storage (only one write transaction at a time)",
        run: nv_storage::nv_poke_begin_rejects_a_second_transaction,
    },
    Scenario {
        name: "conformance.nv.nv_poke_begin_rejects_bad_slots",
        spec_ref: "Group 0x03 — NV_POKE_BEGIN (invalid, active or 0xAA slot)",
        run: nv_storage::nv_poke_begin_rejects_bad_slots,
    },
    Scenario {
        name: "conformance.nv.nv_poke_and_discard_need_a_transaction",
        spec_ref: "Group 0x03 — NV_POKE, NV_POKE_DISCARD (no transaction in progress)",
        run: nv_storage::nv_poke_and_discard_need_a_transaction,
    },
    Scenario {
        name: "conformance.nv.nv_poke_rejects_bad_locations",
        spec_ref: "Group 0x03 — NV_POKE (location MSB above 0x7F; beyond the NV storage size)",
        run: nv_storage::nv_poke_rejects_bad_locations,
    },
    Scenario {
        name: "conformance.nv.nv_peek_reads_storage_during_a_transaction",
        spec_ref: "Group 0x03 — NV_PEEK (always reads NV storage, transaction or not)",
        run: nv_storage::nv_peek_reads_storage_during_a_transaction,
    },
    Scenario {
        name: "conformance.nv.exiting_command_response_mode_discards_the_transaction",
        spec_ref: "Group 0x03 — NV Storage (exit by any route discards the staging buffer)",
        run: nv_storage::exiting_command_response_mode_discards_the_transaction,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_byte_returns_early_for_an_unchanged_byte",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE",
        run: nv_storage::nv_poke_commit_byte_returns_early_for_an_unchanged_byte,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_byte_rejects_slot_aa",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE (A3 of 0xAA is invalid and rejected)",
        run: nv_storage::nv_poke_commit_byte_rejects_slot_aa,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_writes_the_staging_buffer",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT",
        run: nv_storage::nv_poke_commit_writes_the_staging_buffer,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_needs_exclusive_mode",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT (device erase/program sequence)",
        run: nv_storage::nv_poke_commit_needs_exclusive_mode,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_erases_before_programming",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT (device erase/program sequence)",
        run: nv_storage::nv_poke_commit_erases_before_programming,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_needs_a_transaction",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT (no transaction in progress)",
        run: nv_storage::nv_poke_commit_needs_a_transaction,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_byte_performs_the_whole_transaction",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE (BEGIN, POKE, COMMIT in one command)",
        run: nv_storage::nv_poke_commit_byte_performs_the_whole_transaction,
    },
    Scenario {
        name: "conformance.nv.a_commit_outlives_the_session",
        spec_ref: "Group 0x03 — NV Storage (dedicated non-volatile storage)",
        run: nv_storage::a_commit_outlives_the_session,
    },
    Scenario {
        name: "conformance.nv.nv_poke_commit_byte_refused_when_read_only",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE (fails if NV storage is not writable)",
        run: nv_storage::nv_poke_commit_byte_refused_when_read_only,
    },
    Scenario {
        name: "conformance.nv.no_slot_write_leaves_the_window",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE; GET_NV_CAPABILITY Response Format",
        run: nv_storage::no_slot_write_leaves_the_window,
    },
    Scenario {
        name: "conformance.nv.no_slot_write_rejects_a_location_outside_the_window",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE; GET_NV_CAPABILITY Response Format",
        run: nv_storage::no_slot_write_rejects_a_location_outside_the_window,
    },
    Scenario {
        name: "conformance.nv.no_slot_write_refused_during_a_transaction",
        spec_ref: "Group 0x03 — NV_POKE_COMMIT_BYTE",
        run: nv_storage::no_slot_write_refused_during_a_transaction,
    },
    Scenario {
        name: "conformance.nv.no_slot_begin_is_refused",
        spec_ref: "Group 0x03 — NV_POKE_BEGIN",
        run: nv_storage::no_slot_begin_is_refused,
    },
    Scenario {
        name: "conformance.nv.not_valid_in_command_mode",
        spec_ref: "Group 0x03 — NV Storage (command-response mode only)",
        run: nv_storage::not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.nv.command_mode_refusal_takes_its_arguments",
        spec_ref: "Command Mode Constraint — a refused command is framed like any other",
        run: nv_storage::command_mode_refusal_takes_its_arguments,
    },
    Scenario {
        name: "conformance.pipes.get_pipe_info_on_an_in_pipe",
        spec_ref: "Group 0x04 — GET_PIPE_INFO; GET_PIPE_INFO Response Format (free, waiting)",
        run: pipes::get_pipe_info_on_an_in_pipe,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_returns_and_consumes",
        spec_ref: "Group 0x04 — PIPE_READ; PIPE_READ Response Format",
        run: pipes::pipe_read_returns_and_consumes,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_takes_up_to_count",
        spec_ref: "Group 0x04 — PIPE_READ; PIPE_READ Response Format (count, flags bit 1, waiting)",
        run: pipes::pipe_read_takes_up_to_count,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_of_zero_is_256",
        spec_ref: "Group 0x04 — PIPE_READ (a count of zero); PIPE_READ Response Format (count)",
        run: pipes::pipe_read_of_zero_is_256,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_refusals",
        spec_ref: "Group 0x04 — PIPE_READ, PIPE_WRITE (direction, absent pipe, 0xAA)",
        run: pipes::pipe_read_refusals,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_refused_when_another_reader_holds_the_channel",
        spec_ref: "Group 0x04 — PIPE_READ (fails, consuming nothing)",
        run: pipes::pipe_read_refused_when_another_reader_holds_the_channel,
    },
    Scenario {
        name: "conformance.pipes.pipe_read_needs_room_for_its_answer",
        spec_ref: "Group 0x04 — PIPE_READ (response data section too small)",
        run: pipes::pipe_read_needs_room_for_its_answer,
    },
    Scenario {
        name: "conformance.pipes.get_pipe_capability",
        spec_ref: "Group 0x04 — GET_PIPE_CAPABILITY; GET_PIPE_CAPABILITY Response Format",
        run: pipes::get_pipe_capability,
    },
    Scenario {
        name: "conformance.pipes.get_pipe_info",
        spec_ref: "Group 0x04 — GET_PIPE_INFO; GET_PIPE_INFO Response Format; Pipe Types; Far End Types",
        run: pipes::get_pipe_info,
    },
    Scenario {
        name: "conformance.pipes.commands_reject_an_absent_pipe",
        spec_ref: "Group 0x04 — GET_PIPE_INFO, PIPE_WRITE (not a pipe the device exposes)",
        run: pipes::commands_reject_an_absent_pipe,
    },
    Scenario {
        name: "conformance.pipes.get_pipe_info_rejects_pipe_aa",
        spec_ref: "Group 0x04 — GET_PIPE_INFO (a final argument of 0xAA is rejected)",
        run: pipes::get_pipe_info_rejects_pipe_aa,
    },
    Scenario {
        name: "conformance.pipes.pipe_write_transfers_its_payload",
        spec_ref: "Group 0x04 — PIPE_WRITE",
        run: pipes::pipe_write_transfers_its_payload,
    },
    Scenario {
        name: "conformance.pipes.pipe_write_rejects_a_bad_count",
        spec_ref: "Group 0x04 — PIPE_WRITE (A5 must be in the range 0x01 to 0x04)",
        run: pipes::pipe_write_rejects_a_bad_count,
    },
    Scenario {
        name: "conformance.pipes.pipe_write_is_all_or_nothing",
        spec_ref: "Group 0x04 — PIPE_WRITE (all count bytes are transferred or none are)",
        run: pipes::pipe_write_is_all_or_nothing,
    },
    Scenario {
        name: "conformance.pipes.free_reports_the_room_left",
        spec_ref: "GET_PIPE_INFO Response Format — free (unsaturated)",
        run: pipes::free_reports_the_room_left,
    },
    Scenario {
        name: "conformance.pipes.pipe_write_carries_aa_in_every_position",
        spec_ref: "Group 0x04 — PIPE_WRITE (all 256 values are valid in A0 to A3)",
        run: pipes::pipe_write_carries_aa_in_every_position,
    },
    Scenario {
        name: "conformance.pipes.query_commands_need_room_for_their_answer",
        spec_ref: "Group 0x04 — GET_PIPE_CAPABILITY, GET_PIPE_INFO (data section under 8 bytes)",
        run: pipes::query_commands_need_room_for_their_answer,
    },
    Scenario {
        name: "conformance.pipes.not_valid_in_command_mode",
        spec_ref: "Group 0x04 — Pipes (command-response mode only)",
        run: pipes::not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.pipes.query_commands_not_valid_in_command_mode",
        spec_ref: "Group 0x04 — Pipes (command-response mode only)",
        run: pipes::query_commands_not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.aux.get_aux_capability",
        spec_ref: "Group 0x05 — GET_AUX_CAPABILITY; GET_AUX_CAPABILITY Response Format",
        run: aux::get_aux_capability,
    },
    Scenario {
        name: "conformance.aux.group_info_describes_every_group",
        spec_ref: "Group 0x05 — GET_AUX_GROUP_INFO; Auxiliary Pin Group Types",
        run: aux::group_info_describes_every_group,
    },
    Scenario {
        name: "conformance.aux.pin_info_reports_flags",
        spec_ref: "GET_AUX_PIN_INFO Response Format",
        run: aux::pin_info_reports_flags,
    },
    Scenario {
        name: "conformance.aux.one_rom_withholds_pins_it_is_serving_with",
        spec_ref: "One ROM policy, not RBCP — GET_AUX_PIN_INFO flags bit 0",
        run: aux::one_rom_withholds_pins_it_is_serving_with,
    },
    Scenario {
        name: "conformance.aux.one_rom_offers_pins_whose_input_it_forces",
        spec_ref: "One ROM policy, not RBCP — GET_AUX_PIN_INFO flags bit 0; SET_AUX",
        run: aux::one_rom_offers_pins_whose_input_it_forces,
    },
    Scenario {
        name: "conformance.aux.queries_reject_an_absent_group_or_pin",
        spec_ref: "Group 0x05 — Auxiliary I/O (group or pin not one the device exposes)",
        run: aux::queries_reject_an_absent_group_or_pin,
    },
    Scenario {
        name: "conformance.aux.query_commands_need_room_for_their_answer",
        spec_ref: "Group 0x05 — Auxiliary I/O (data section under 8 bytes)",
        run: aux::query_commands_need_room_for_their_answer,
    },
    Scenario {
        name: "conformance.aux.not_valid_in_command_mode",
        spec_ref: "Group 0x05 — Auxiliary I/O (command-response mode only)",
        run: aux::not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.aux.argument_counts_are_consumed_exactly",
        spec_ref: "Command Framing — Command Mode Constraint (Group 0x05)",
        run: aux::argument_counts_are_consumed_exactly,
    },
    Scenario {
        name: "conformance.aux.set_aux_drives_and_releases_a_pin",
        spec_ref: "Group 0x05 — SET_AUX; Auxiliary Pin States",
        run: aux::set_aux_drives_and_releases_a_pin,
    },
    Scenario {
        name: "conformance.aux.pin_info_and_set_aux_agree_on_drivability",
        spec_ref: "Group 0x05 — SET_AUX (the pin is not drivable); GET_AUX_PIN_INFO flags bit 0",
        run: aux::pin_info_and_set_aux_agree_on_drivability,
    },
    Scenario {
        name: "conformance.aux.set_aux_holds_before_completing",
        spec_ref: "Group 0x05 — SET_AUX (the device times the hold)",
        run: aux::set_aux_holds_before_completing,
    },
    Scenario {
        name: "conformance.aux.set_aux_zero_hold_completes_at_once",
        spec_ref: "Auxiliary Pin States — a hold of zero holds until a subsequent SET_AUX",
        run: aux::set_aux_zero_hold_completes_at_once,
    },
    Scenario {
        name: "conformance.aux.set_aux_rejects_an_undefined_state",
        spec_ref: "Group 0x05 — SET_AUX (state is not a defined value)",
        run: aux::set_aux_rejects_an_undefined_state,
    },
    Scenario {
        name: "conformance.aux.set_aux_validates_after_only_with_a_hold",
        spec_ref: "Group 0x05 — SET_AUX (hold is non-zero and after is not a defined value)",
        run: aux::set_aux_validates_after_only_with_a_hold,
    },
    Scenario {
        name: "conformance.aux.set_aux_accepts_a_hold_of_the_reported_maximum",
        spec_ref: "Group 0x05 — SET_AUX (hold exceeds the maximum reported)",
        run: aux::set_aux_accepts_a_hold_of_the_reported_maximum,
    },
    Scenario {
        name: "conformance.aux.set_aux_rejects_a_hold_above_the_maximum",
        spec_ref: "Group 0x05 — SET_AUX (hold exceeds the maximum reported)",
        run: aux::set_aux_rejects_a_hold_above_the_maximum,
    },
    Scenario {
        name: "conformance.aux.pin_state_survives_leaving_command_response_mode",
        spec_ref: "Group 0x05 — Auxiliary I/O (a pin's state persists)",
        run: aux::pin_state_survives_leaving_command_response_mode,
    },
    Scenario {
        name: "conformance.aux.pin_state_survives_rbcp_reset",
        spec_ref: "Group 0x05 — Auxiliary I/O (a pin's state persists across RBCP_RESET)",
        run: aux::pin_state_survives_rbcp_reset,
    },
    Scenario {
        name: "conformance.aux.set_aux_and_exit_writes_no_header_and_exits",
        spec_ref: "Group 0x05 — SET_AUX_AND_EXIT",
        run: aux::set_aux_and_exit_writes_no_header_and_exits,
    },
    Scenario {
        name: "conformance.aux.terminal_commands_hold_before_exiting",
        spec_ref: "Group 0x05 — SET_AUX_AND_EXIT, SET_AUX_SWITCH_EXIT (the device times the hold)",
        run: aux::terminal_commands_hold_before_exiting,
    },
    Scenario {
        name: "conformance.aux.set_aux_switch_exit_switches_and_exits",
        spec_ref: "Group 0x05 — SET_AUX_SWITCH_EXIT; SET_AUX_SWITCH_EXIT Ordering",
        run: aux::set_aux_switch_exit_switches_and_exits,
    },
    Scenario {
        name: "conformance.aux.set_aux_switch_exit_records_the_slot_loaded",
        spec_ref: "Group 0x05 — SET_AUX_SWITCH_EXIT; Group 0x01 — GET_SERVED_SLOT_INFO",
        run: aux::set_aux_switch_exit_records_the_slot_loaded,
    },
    Scenario {
        name: "conformance.aux.set_aux_switch_exit_rejects_reserved_flags",
        spec_ref: "SET_AUX_SWITCH_EXIT Ordering — bits 7:1 reserved",
        run: aux::set_aux_switch_exit_rejects_reserved_flags,
    },
    Scenario {
        name: "conformance.aux.set_aux_switch_exit_slot_aa_neither_sets_nor_switches",
        spec_ref: "Group 0x05 — SET_AUX_SWITCH_EXIT (an A6 value of 0xAA is invalid)",
        run: aux::set_aux_switch_exit_slot_aa_neither_sets_nor_switches,
    },
    Scenario {
        name: "conformance.aux.set_aux_switch_exit_absent_slot_neither_sets_nor_switches",
        spec_ref: "Group 0x05 — SET_AUX_SWITCH_EXIT (the RAM slot specified is invalid)",
        run: aux::set_aux_switch_exit_absent_slot_neither_sets_nor_switches,
    },
    Scenario {
        name: "conformance.aux.set_aux_rejects_group_aa",
        spec_ref: "Group 0x05 — SET_AUX (a final argument of 0xAA is rejected)",
        run: aux::set_aux_rejects_group_aa,
    },
    Scenario {
        name: "conformance.aux.no_groups_without_the_gpio_calls",
        spec_ref: "Group 0x05 — Auxiliary I/O (a device exposing no auxiliary pins)",
        run: aux::no_groups_without_the_gpio_calls,
    },
    Scenario {
        name: "conformance.led.get_led_capability",
        spec_ref: "Group 0x06 — GET_LED_CAPABILITY; GET_LED_CAPABILITY Response Format",
        run: led::get_led_capability,
    },
    Scenario {
        name: "conformance.led.led_info_describes_every_led",
        spec_ref: "GET_LED_INFO Response Format; LED Types; LED Modes",
        run: led::led_info_describes_every_led,
    },
    Scenario {
        name: "conformance.led.mono_led_reports_the_colour_it_shows",
        spec_ref: "GET_LED_INFO Response Format — the colour an LED shows when lit",
        run: led::mono_led_reports_the_colour_it_shows,
    },
    Scenario {
        name: "conformance.led.set_led_drives_every_mode_it_claims",
        spec_ref: "Group 0x06 — SET_LED; LED Modes",
        run: led::set_led_drives_every_mode_it_claims,
    },
    Scenario {
        name: "conformance.led.set_led_round_trips_colour_and_brightness",
        spec_ref: "Group 0x06 — SET_LED; GET_LED_INFO Response Format",
        run: led::set_led_round_trips_colour_and_brightness,
    },
    Scenario {
        name: "conformance.led.all_zero_colour_is_the_device_s_own",
        spec_ref: "Group 0x06 — Colour",
        run: led::all_zero_colour_is_the_device_s_own,
    },
    Scenario {
        name: "conformance.led.set_led_round_trips_a_period",
        spec_ref: "Group 0x06 — SET_LED (period, in units of 100ms)",
        run: led::set_led_round_trips_a_period,
    },
    Scenario {
        name: "conformance.led.mode_info_describes_every_supported_mode",
        spec_ref: "Group 0x06 — GET_LED_MODE_INFO; GET_LED_MODE_INFO Response Format",
        run: led::mode_info_describes_every_supported_mode,
    },
    Scenario {
        name: "conformance.led.set_led_honours_the_reported_floor",
        spec_ref: "Group 0x06 — SET_LED (period outside the range GET_LED_MODE_INFO reports)",
        run: led::set_led_honours_the_reported_floor,
    },
    Scenario {
        name: "conformance.led.mode_info_rejects_what_it_cannot_describe",
        spec_ref: "Group 0x06 — GET_LED_MODE_INFO (mode not supported; LED absent; 0xAA)",
        run: led::mode_info_rejects_what_it_cannot_describe,
    },
    Scenario {
        name: "conformance.led.set_led_hold_does_not_block",
        spec_ref: "Group 0x06 — Hold",
        run: led::set_led_hold_does_not_block,
    },
    Scenario {
        name: "conformance.led.a_second_bounded_mode_keeps_the_first_restore_point",
        spec_ref: "Group 0x06 — Hold (only one restore point is remembered)",
        run: led::a_second_bounded_mode_keeps_the_first_restore_point,
    },
    Scenario {
        name: "conformance.led.set_led_rejects_what_it_cannot_do",
        spec_ref: "Group 0x06 — SET_LED (mode not supported, brightness above 100)",
        run: led::set_led_rejects_what_it_cannot_do,
    },
    Scenario {
        name: "conformance.led.implementation_specific_mode_is_honoured_or_refused",
        spec_ref: "LED Modes — 0x80-0xFE reserved for implementation-specific use",
        run: led::implementation_specific_mode_is_honoured_or_refused,
    },
    Scenario {
        name: "conformance.led.commands_reject_an_absent_led",
        spec_ref: "Group 0x06 — LEDs (LED not one the device has; 0xAA)",
        run: led::commands_reject_an_absent_led,
    },
    Scenario {
        name: "conformance.led.query_commands_need_room_for_their_answer",
        spec_ref: "Group 0x06 — GET_LED_CAPABILITY, GET_LED_INFO (data section too small)",
        run: led::query_commands_need_room_for_their_answer,
    },
    Scenario {
        name: "conformance.led.not_valid_in_command_mode",
        spec_ref: "Group 0x06 — LEDs; Command Framing — Command Mode Constraint",
        run: led::not_valid_in_command_mode,
    },
    Scenario {
        name: "conformance.led.argument_counts_are_consumed_exactly",
        spec_ref: "Command Framing — argument counts are fixed per GROUP+CMD",
        run: led::argument_counts_are_consumed_exactly,
    },
    Scenario {
        name: "conformance.led.led_state_survives_the_session",
        spec_ref: "Group 0x06 — an LED's state persists across the session and RBCP_RESET",
        run: led::led_state_survives_the_session,
    },
    Scenario {
        name: "conformance.led.led_state_survives_a_slot_switch",
        spec_ref: "Group 0x06 — LEDs (One ROM: a slot switch leaves the LEDs alone)",
        run: led::led_state_survives_a_slot_switch,
    },
    Scenario {
        name: "conformance.slots.commands_reject_a_slot_the_device_lacks",
        spec_ref: "Groups 0x01, 0x02, 0x03 — commands naming a RAM slot (the slot is invalid)",
        run: slots::commands_reject_a_slot_the_device_lacks,
    },
    Scenario {
        name: "conformance.reset.group_and_command_bytes_match",
        spec_ref: "Communication Initiation — Resetting the Device",
        run: reset::group_and_command_bytes_match,
    },
    Scenario {
        name: "conformance.reset.exits_without_writing_a_response",
        spec_ref: "Group 0xAA — RBCP_RESET",
        run: reset::exits_without_writing_a_response,
    },
    Scenario {
        name: "conformance.reset.exit_allows_re_entry",
        spec_ref: "Group 0xAA — RBCP_RESET; Group 0x00 — ENTER_CMD_RESP",
        run: reset::exit_allows_re_entry,
    },
    Scenario {
        name: "conformance.reset.off_page_reset_is_filtered",
        spec_ref: "Communication Initiation — Resetting the Device (command page)",
        run: reset::off_page_reset_is_filtered,
    },
    Scenario {
        name: "conformance.reset.recommended_sequence_recovers_from_desync",
        spec_ref: "Communication Initiation — Resetting the Device",
        run: reset::recommended_sequence_recovers_from_desync,
    },
    Scenario {
        name: "conformance.processing_sequence.nop",
        spec_ref: "Command-Response Mode — Command Processing Sequence; Response Header",
        run: processing_sequence::nop,
    },
    Scenario {
        name: "conformance.processing_sequence.token_continues_across_entry",
        spec_ref: "Response Header — Token; Bootstrap — Entering Command-Response Mode",
        run: processing_sequence::token_continues_across_entry,
    },
    Scenario {
        name: "conformance.processing_sequence.token_wraps",
        spec_ref: "Response Header — Token",
        run: processing_sequence::token_wraps,
    },
    Scenario {
        name: "conformance.processing_sequence.entry_writes_the_header_in_order",
        spec_ref: "Command-Response Mode — Command Processing Sequence; Response Header; \
                   Bootstrap — Entering Command-Response Mode",
        run: processing_sequence::entry_writes_the_header_in_order,
    },
    Scenario {
        name: "conformance.processing_sequence.nop_writes_the_header_in_order",
        spec_ref: "Command-Response Mode — Command Processing Sequence; Response Header",
        run: processing_sequence::nop_writes_the_header_in_order,
    },
    Scenario {
        name: "conformance.processing_sequence.refusal_writes_the_header_in_order",
        spec_ref: "Command Processing Sequence (a command the device refuses)",
        run: processing_sequence::refusal_writes_the_header_in_order,
    },
    Scenario {
        name: "conformance.processing_sequence.oversized_entry_leaves_the_reserved_bytes_alone",
        spec_ref: "Response Header — Reserved (not written where the entry fails)",
        run: processing_sequence::oversized_entry_leaves_the_reserved_bytes_alone,
    },
    Scenario {
        name: "conformance.processing_sequence.refused_re_entry_leaves_the_reserved_bytes_alone",
        spec_ref: "Response Header — Reserved (not written where the entry fails)",
        run: processing_sequence::refused_re_entry_leaves_the_reserved_bytes_alone,
    },
    Scenario {
        name: "conformance.processing_sequence.entry_zeroes_the_reserved_bytes",
        spec_ref: "Response Header — Reserved",
        run: processing_sequence::entry_zeroes_the_reserved_bytes,
    },
    Scenario {
        name: "conformance.rom_types.served_type_from_ram_slot_info",
        spec_ref: "ROM Types; GET_RAM_SLOT_INFO Response Format",
        run: rom_types::served_type_from_ram_slot_info,
    },
    Scenario {
        name: "conformance.rom_types.flash_slot_types_from_flash_slot_info",
        spec_ref: "ROM Types; GET_FLASH_SLOT_INFO Response Format",
        run: rom_types::flash_slot_types_from_flash_slot_info,
    },
    Scenario {
        name: "conformance.rom_types.flash_slot_types_from_flash_slot_info_all",
        spec_ref: "ROM Types; GET_FLASH_SLOT_INFO_ALL Response Format",
        run: rom_types::flash_slot_types_from_flash_slot_info_all,
    },
    Scenario {
        name: "conformance.ring.overflow_then_recovers",
        spec_ref: "Device robustness — host outpacing the capture ring",
        run: ring::overflow_then_recovers,
    },
];

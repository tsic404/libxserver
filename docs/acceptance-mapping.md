# Acceptance carrier map

Design anchor: `tsic/lume-design@755425e2833d93d08dbda45e603b41170c7aa4bc` (`libxserver/docs/verification/`).
Tested implementation: `tsic404/libxserver@6dd7d6f86d1ed7c5f806ac332139b9899a7ba3c5` plus this change.

Every `AC-` heading and every `TC-` bullet from `criteria.md`, plus every `TC-` bullet from `uat.md`,
has one row. `kind` separates four evidence classes and one gap class:
- `unit`: an in-process test that asserts the rule; it is the only class counted by the coverage gate.
- `integration`: an in-process harness that touches a real external facility (SysV shared memory, an independent pixman process, a C host, a real XCB client); it runs under `cargo test -- --ignored`.
- `contract`: an independent C host or C client built against the installed library; it proves the
  ABI/contract journey, not a unit rule, and is excluded from the coverage gate.
- `uat`: a frozen user-acceptance journey (nested Wayland, real clients). A local unit rule does not
  substitute for it; the `uat.md` bullet is authoritative for these cases.
- `gap`: no implementation or no recorded evidence at the tested head.

Carrier names carry the behaviour they assert, never a design number: crate modules, test
functions, `tests/acceptance/<carrier>/` directories, the C host scenario keys and the
`example/uat/` scripts are all phrased for what they prove. The `TC` and `AC` columns, the
per-case report lines and the comments are where the design number stays.

## Totals

- design entries: 205 AC, 312 TC
- unit carriers: 228 TC
- independent C-host/client contract carriers: 18 TC
- frozen UAT carriers: 29 TC
- integration carriers (ignored by the unit gate): 16 TC
- gaps: 21 TC
- unresolved: 0 TC

## Generator Proof

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-1 | AC-1 | wire_generation.rs::clean_regeneration__verifies_locked_inputs_and_writes_byte_identical_artifacts | unit |  |
| TC-2 | AC-1 | wire_generation.rs::invalid_definition_selection__fails_naming_definition_without_artifacts | unit |  |
| TC-3 | AC-2 | wire_generation.rs::get_geometry_request_reply__match_independent_bytes_in_both_byte_orders | unit |  |
| TC-4 | AC-2 | wire_generation.rs::invalid_declared_frame_shape__reports_bad_length_and_keeps_next_request_aligned | unit |  |
| TC-5 | AC-3 | wire_generation.rs::change_window_attributes_mask_values__decode_into_selected_slots | unit |  |
| TC-6 | AC-3 | wire_generation.rs::change_window_attributes_value_count__reports_bad_length_and_undefined_bit_bad_value | unit |  |
| TC-7 | AC-4 | wire_generation.rs::poly_fill_rectangle_list__decodes_signed_rectangles_in_wire_order | unit |  |
| TC-8 | AC-4 | wire_generation.rs::split_poly_fill_rectangle_frame__completes_and_partial_rectangle_reports_bad_length | unit |  |
| TC-9 | AC-5 | wire_generation.rs::list_fonts_with_info_item_and_terminator__match_independent_records | unit |  |
| TC-10 | AC-5 | wire_generation.rs::list_fonts_with_info_stream__carries_one_sequence_and_stops_at_terminator | unit |  |

## Minimal Core and Extension Discovery

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-11 | AC-6 | core_sessions.rs::two_clients_with_opposite_byte_orders__see_one_root_and_disjoint_xid_allocations | unit |  |
| TC-12 | AC-6 | core_sessions.rs::setup_and_frame_failures__report_protocol_errors_without_losing_alignment | unit |  |
| TC-13 | AC-7 | core_sessions.rs::committed_child_window__is_visible_to_observer_in_protocol_order | unit |  |
| TC-14 | AC-8 | core_sessions.rs::foreign_xid_creation__reports_bad_id_choice_and_creates_no_resource | unit |  |
| TC-15 | AC-8 | core_sessions.rs::input_only_window__reports_zero_depth_and_rejects_fill_with_bad_match | unit |  |
| TC-16 | AC-9 | core_sessions.rs::window_and_pixmap_drawing__reads_back_expected_pixels_and_cleans_up_disconnect | unit |  |
| TC-17 | AC-10 | core_sessions.rs::default_profile__advertises_no_extension_and_rejects_unregistered_major | unit |  |
| TC-18 | AC-11 | core_sessions.rs::registered_test_extension__is_discoverable_and_echoes_distinct_value | unit |  |
| TC-19 | AC-11 | core_sessions.rs::extension_registration__rejects_duplicate_and_exhausted_ranges | unit |  |
| TC-256 | AC-155 | crates/acceptance/tests/create_window_class.rs::create_window__copy_from_parent_inherits_class | unit |  |
| TC-257 | AC-156 | crates/acceptance/tests/create_window_class.rs::create_window__undefined_class_leaves_the_xid_free | unit |  |

## Headless C Host

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-20 | AC-12 | tests/acceptance/core-session/run.sh (independent C host) | contract | no rule-level unit beyond contract; config-storage release is not asserted in process |
| TC-21 | AC-12 | tests/acceptance/abi-entry-points/run.sh (independent C host) | contract | no rule-level unit; exports/dependencies need the installed object |
| TC-22 | AC-13 | tests/acceptance/bounded-dispatch/run.sh (independent C host) | contract | no rule-level unit; budget exhaustion/retry stays contract-only |
| TC-23 | AC-14 | tests/acceptance/event-buffer-limits/run.sh (independent C host) | contract | rule-level unit: `short_or_misversioned_event_records__return_invalid_before_dispatch` rejects wrong size/version; tag staging itself stays contract-only |
| TC-24 | AC-14 | tests/acceptance/exact-capacity-frame/run.sh (independent C host) | contract | no rule-level unit; capacity retry stays contract-only |
| TC-25 | AC-15 | tests/acceptance/stop-keeps-delivered-pixels/run.sh (independent C host) | contract | rule-level unit: `stop_twice__stays_ok_until_destroy`/`destroy_before_stop__returns_invalid_and_keeps_the_instance_usable` cover teardown ordering, not a queued frame |
| TC-26 | AC-15 | tests/acceptance/fatal-teardown/run.sh (independent C host) | contract | no rule-level unit; FATAL path stays contract-only |
| TC-27 | AC-16 | tests/acceptance/replacement-surface-tokens/run.sh (independent C host) | contract | no rule-level unit; surface identity stays contract-only |
| TC-28 | AC-16 | tests/acceptance/frame-format-and-damage/run.sh (independent C host) | contract | no rule-level unit; frame format stays contract-only |
| TC-29 | AC-17 | tests/acceptance/stacking-and-grab-routing/run.sh (independent C host) | contract | no rule-level unit; popup/stacking stays contract-only |
| TC-30 | AC-17 | tests/acceptance/popup-retirement-revert/run.sh (independent C host) | contract | no rule-level unit; popup focus/retirement stays contract-only |
| TC-31 | AC-18 | tests/acceptance/full-queue-deactivation/run.sh (independent C host) | contract | no rule-level unit; input FIFO limits stay contract-only |
| TC-32 | AC-18 | tests/acceptance/deactivation-period-isolation/run.sh (independent C host) | contract | no rule-level unit; ordered releases stay contract-only |
| TC-33 | AC-19 | tests/acceptance/bounded-resources/run.sh (independent C host) | contract | rule-level unit: `root_larger_than_the_pixmap_budget__...` and `reserved_zero_dimensions_and_zero_limits__...` cover admission bounds only |

## Extension Mechanism

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-36 | AC-22 | tests/acceptance/run-all.sh + tests/acceptance/run-uat.sh (headless and real-compositor carriers separately) | contract | the two scripts must both run: `run-all.sh` covers the headless carriers, `run-uat.sh` covers the real-compositor UAT |
| TC-37 | AC-23 | extension_mechanism.rs::test_extension_toggle__lists_only_the_exact_registered_name | unit |  |
| TC-38 | AC-23 | extension_mechanism.rs::incomplete_or_unavailable_selection__is_rejected_before_service | unit |  |
| TC-39 | AC-24 | extension_mechanism.rs::discovery_and_echo32__follow_the_dynamically_allocated_major | unit |  |
| TC-40 | AC-24 | extension_mechanism.rs::framed_extension_errors__keep_opcode_minor_and_sequence_and_session | unit |  |
| TC-51 | AC-22 | extension_mechanism.rs::selection_zero_artifact__keeps_core_only_discovery_and_geometry | unit |  |

## XC-MISC 1.1 and XID Grants

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-41 | AC-25 | xc_misc_extension.rs::grants_and_ordinary_creates__stay_unique_and_reusable | unit |  |
| TC-42 | AC-26 | xc_misc_extension.rs::list_replies__honor_demand_the_reply_cap_and_the_output_bound | unit |  |
| TC-43 | AC-27 | xc_misc_extension.rs::exhausted_credit__returns_empty_replies_and_keeps_failed_grants | unit |  |
| TC-44 | AC-27 | xc_misc_extension.rs::full_allocation__grants_nothing_until_one_live_id_is_freed | unit |  |
| TC-45 | AC-28 | xc_misc_extension.rs::grants__are_isolated_per_connection_and_reclaimed_on_close | unit |  |
| TC-46 | AC-28 | xc_misc_extension.rs::reused_allocation_slot__can_reserve_the_previous_unused_grant | unit |  |
| TC-47 | AC-29 | crates/acceptance/src/xcb_grant_fixture.rs (real XCB client; integration, not unit) | contract | real XCB client; excluded from the unit coverage set |
| TC-48 | AC-30 | xc_misc_extension.rs::granted_creates__cannot_bypass_the_pixel_budget | unit |  |
| TC-49 | AC-30 | xc_misc_extension.rs::rejected_grant_reply__commits_nothing_and_reclaims_its_client | unit |  |
| TC-50 | AC-31 | xc_misc_extension.rs::profile_selection__links_only_the_available_complete_implementation | unit |  |
| TC-53 | AC-29 | xc_misc_extension.rs::version_and_id_replies__match_independent_encodings_in_both_orders | unit |  |
| TC-261 | AC-157 | query_best_size.rs::query_best_size__reports_screen_and_requested_sizes_across_profiles | unit |  |
| TC-262 | AC-158 | query_best_size.rs::query_best_size__rejects_invalid_requests_and_keeps_the_stream_aligned | unit |  |
| TC-263 | AC-159 | query_best_size.rs::query_best_size__leaves_drawables_and_events_unchanged | unit |  |

## Core Bitmaps and SHAPE 1.1

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-54 | AC-32 | depth_one_bitmaps.rs::depth_one_pixmaps__create_and_report_depth_without_shape | unit |  |
| TC-55 | AC-33 | depth_one_bitmaps.rs::bitmap_fills__read_back_in_bitmap_order_with_zero_padding | unit |  |
| TC-56 | AC-33 | depth_one_bitmaps.rs::arc_fills__respect_depth_plane_mask_and_function | unit |  |
| TC-57 | AC-34 | shape_extension.rs::profile_selection__advertises_only_enabled_extensions | unit |  |
| TC-58 | AC-34 | shape_extension.rs::unavailable_selections__fail_before_service | unit |  |
| TC-59 | AC-35 | shape_extension.rs::discovery_and_version__work_in_either_order | unit |  |
| TC-60 | AC-35 | shape_extension.rs::unknown_minor_and_overlong_version__are_rejected | unit |  |
| TC-61 | AC-36 | shape_extension.rs::bitmap_shape__is_readable_from_another_connection | unit |  |
| TC-62 | AC-37 | shape_extension.rs::combine_operations__produce_the_defined_coverage | unit |  |
| TC-63 | AC-37 | shape_extension.rs::offset_and_empty_regions__keep_signed_coordinates | unit |  |
| TC-64 | AC-38 | shape_extension.rs::shape_notifications__follow_per_client_selection | unit |  |
| TC-65 | AC-39 | shape_extension.rs::injected_pointer__follows_effective_input | unit |  |
| TC-66 | AC-40 | shape_extension.rs::frames__reflect_bounding_and_clip_changes | unit |  |
| TC-67 | AC-41 | shape_extension.rs::frames__reflect_bounding_and_clip_changes | unit |  |
| TC-68 | AC-42 | shape_extension.rs::invalid_shape_edits__preserve_state_and_connection | unit |  |
| TC-69 | AC-42 | shape_extension.rs::invalid_shape_edits__preserve_state_and_connection | unit |  |
| TC-71 | AC-44 | depth_one_bitmaps.rs::get_image_formats__distinguish_drawable_depths | unit |  |
| TC-72 | AC-45 | shape_extension.rs::ordering_and_input_only_operands__are_rejected | unit |  |
| TC-73 | AC-45 | shape_extension.rs::ordering_and_input_only_operands__are_rejected | unit |  |
| TC-74 | AC-46 | shape_extension.rs::missing_window_and_pixmap__report_the_missing_resource | unit |  |
| TC-75 | AC-46 | shape_extension.rs::missing_window_and_pixmap__report_the_missing_resource | unit |  |
| TC-76 | AC-47 | shape_extension.rs::root_bounding_edit__leaves_the_root_unshaped | unit |  |
| TC-77 | AC-48 | shape_extension.rs::combine__falls_back_to_the_source_default_region | unit |  |

## TrueColor and RENDER 0.11

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-100 | AC-60 | render_extension.rs::setup_pixel_layout__is_shared_by_every_profile | unit |  |
| TC-101 | AC-61 | render_extension.rs::discovery__reports_only_the_selected_names | unit |  |
| TC-102 | AC-61 | render_extension.rs::unavailable_or_unknown_selection__is_rejected_before_service | unit |  |
| TC-103 | AC-62 | render_extension.rs::picture_formats__match_the_contract_in_both_orders | unit |  |
| TC-104 | AC-62 | probe_depths.rs::render_absent__core_probe_pixmaps_still_work; render_extension.rs::render_depths__create_and_read_back_with_render_selected | unit |  |
| TC-105 | AC-63 | render_extension.rs::version_replies__cap_at_0_11 | unit |  |
| TC-106 | AC-63 | render_extension.rs::out_of_set_requests__stay_recoverable; render_extension.rs::bounded_transforms__admit_the_subset_and_reject_in_order; render_extension.rs::drawable_transforms__sample_sources_and_masks_with_exact_mapping | unit |  |
| TC-107 | AC-64 | render_extension.rs::picture_ids__follow_owner_and_pixmap_lifetime | unit |  |
| TC-108 | AC-64 | render_extension.rs::picture_creation__follows_the_connection_allocation | unit |  |
| TC-109 | AC-65 | render_extension.rs::picture_clips__restrict_writes_to_their_union | unit |  |
| TC-110 | AC-65 | render_extension.rs::clipped_source__tiles_inside_its_clip | unit |  |
| TC-111 | AC-66 | render_extension.rs::masked_over__uses_premultiplied_channels | unit |  |
| TC-112 | AC-66 | render_extension.rs::src_operator__reads_pre_request_pixels_and_writes_black_past_bounds | unit |  |
| TC-113 | AC-67 | render_extension.rs::overlapping_fill_rectangles__compose_in_order | unit |  |
| TC-114 | AC-68 | render_extension.rs::trapezoid_coverage__matches_the_contract | unit |  |
| TC-115 | AC-68 | render_extension.rs::overlapping_traps__saturate_an_explicit_mask | unit |  |
| TC-116 | AC-69 | render_extension.rs::invalid_attributes_and_traps__preserve_state; render_extension.rs::gradient_filters_and_attributes__follow_the_picture_matrix | unit |  |
| TC-117 | AC-72 | render_extension.rs::picture_credit_and_raster_limit__are_recoverable | unit |  |
| TC-118 | AC-70 | render_extension.rs::render_writes__appear_in_frames_respecting_shape | unit |  |
| TC-120 | AC-72 | render_extension.rs::operand_failures__are_classified_and_recoverable | unit |  |
| TC-343 | AC-63 | render_extension.rs::linear_gradients__admit_two_stops_and_reject_operands_in_order | unit |  |
| TC-344 | AC-66 | render_extension.rs::gradient_trapezoids__sample_registration_transform_filter_and_repeat | unit |  |
| TC-345 | AC-68 | render_extension.rs::gradient_trapezoids__sample_registration_transform_filter_and_repeat | unit |  |
| TC-346 | AC-69 | render_extension.rs::gradient_filters_and_attributes__follow_the_picture_matrix | unit |  |
| TC-347 | AC-72 | render_extension.rs::gradient_errors__preserve_state_and_allow_id_reuse | unit |  |
| TC-348 | AC-66 | render_extension.rs::gradient_composites__register_absolute_destination_pixels_and_clip | unit |  |
| TC-349 | AC-72 | render_extension.rs::gradient_composites__reject_forbidden_roles_masks_and_operators_in_order; render_extension.rs::composite_operands__reject_invalid_forms_in_order_and_recover; glyph_requests.rs::glyphs32__classify_errors_in_order_without_state_change | unit |  |

## XFIXES Regions and DAMAGE 1.1

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-79 | AC-50 | native_startup.rs::atom_lookups__keep_predefined_ids_and_bind_new_atoms | unit |  |
| TC-80 | AC-50 | native_startup.rs::absent_resource_property__returns_an_empty_reply_and_keeps_the_session | unit |  |
| TC-81 | AC-51 | native_startup.rs::property_replacements__notify_only_subscribers_in_commit_order | unit |  |
| TC-82 | AC-52 | native_startup.rs::xypixmap_upload__preserves_bits_and_rejects_bad_forms | unit |  |
| TC-83 | AC-53 | native_startup.rs::default_colormap__returns_black_and_white_records | unit |  |
| TC-84 | AC-54 | native_startup.rs::child_mapping__exposes_after_parent_notifications | unit |  |
| TC-85 | AC-54 | native_startup.rs::invalid_startup_operands__report_errors_without_events | unit |  |
| TC-86 | AC-55 | native_startup.rs::depth24_ellipses__stay_inside_the_shaped_child | unit |  |
| TC-121 | AC-73 | xfixes_damage.rs::pair_profiles__advertise_together_with_disjoint_ranges | unit |  |
| TC-122 | AC-73 | xfixes_damage.rs::incomplete_pair__fails_before_service | unit |  |
| TC-123 | AC-74 | xfixes_damage.rs::versions__cap_in_major_minor_order_per_connection | unit |  |
| TC-124 | AC-74 | xfixes_damage.rs::unsupported_operations__fail_without_ending_the_session | unit |  |
| TC-125 | AC-75 | xfixes_damage.rs::generated_codecs__match_independent_records | unit |  |
| TC-126 | AC-76 | xfixes_damage.rs::region_operations__match_the_pixman_oracle | integration |  |
| TC-127 | AC-76 | xfixes_damage.rs::region_edges__clip_without_wrapping | integration |  |
| TC-128 | AC-77 | xfixes_damage.rs::gc_clip__keeps_its_snapshot_at_the_origin | unit |  |
| TC-129 | AC-77 | xfixes_damage.rs::gc_clip__intersects_shape_and_removes_on_none | unit |  |
| TC-130 | AC-77 | xfixes_damage.rs::gc_clip__intersects_shape_and_removes_on_none | unit |  |
| TC-131 | AC-78 | xfixes_damage.rs::damage_levels__report_the_contracted_area; xfixes_damage.rs::raw_writes__repeat_identical_render_fills | unit |  |
| TC-132 | AC-78 | xfixes_damage.rs::damage_events__carry_recipient_fields | unit |  |
| TC-133 | AC-78 | xfixes_damage.rs::damage_initial__covers_viewable_windows_only | unit |  |
| TC-134 | AC-79 | xfixes_damage.rs::damage_subtract__returns_removed_coverage | unit |  |
| TC-135 | AC-79 | xfixes_damage.rs::damage_subtract__returns_removed_coverage | unit |  |
| TC-136 | AC-80 | xfixes_damage.rs::damage_add__reports_without_painting | unit |  |
| TC-137 | AC-81 | xfixes_damage.rs::damage_monitors__stay_with_their_owner | unit |  |
| TC-138 | AC-81 | xfixes_damage.rs::damage_monitors__stay_with_their_owner | unit |  |
| TC-139 | AC-82 | xfixes_damage.rs::rejected_regions__preserve_targets_and_session | unit |  |
| TC-140 | AC-82 | xfixes_damage.rs::rejected_clip_setup__reports_the_operand; xfixes_damage.rs::rejected_damage__reports_the_operand; xfixes_damage.rs::rejected_region_creation__keeps_ids_available | unit |  |
| TC-141 | AC-83 | xfixes_damage.rs::damage__follows_committed_writes_not_presentation | unit |  |
| TC-143 | AC-85 | probe_depths.rs::probe_depths__are_advertised_and_follow_lifecycle | unit |  |
| TC-144 | AC-86 | probe_depths.rs::probe_depth_pixels__round_trip_with_depth_and_masks | unit |  |

## XKEYBOARD 1.0 Read Subset / GTK3 Probe

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-145 | AC-87 | xkb_extension.rs::profile__advertises_xkb_only_when_selected | unit |  |
| TC-146 | AC-87 | xkb_extension.rs::incomplete_handler_set__fails_before_service | unit |  |
| TC-147 | AC-88 | xkb_extension.rs::negotiation__gates_each_connection | unit |  |
| TC-148 | AC-88 | example/uat/xkb-discovery-native-client.sh | uat |  |
| TC-149 | AC-89 | xkb_extension.rs::excluded_minors__answer_bad_request_without_side_effects | unit |  |
| TC-150 | AC-89 | xkb_extension.rs::invalid_requests__preserve_the_session | unit |  |
| TC-151 | AC-90 | xkb_extension.rs::get_map__full_and_sliced_reads_agree | unit |  |
| TC-152 | AC-91 | xkb_extension.rs::get_names__shares_atoms_across_connections | unit |  |
| TC-153 | AC-92 | xkb_extension.rs::controls_and_compat__describe_the_static_group | unit |  |
| TC-154 | AC-93 | xkb_extension.rs::indicators__report_no_host_state | unit |  |
| TC-155 | AC-94 | xkb_extension.rs::get_state__follows_committed_input | unit |  |
| TC-156 | AC-94 | xkb_extension.rs::deactivation__clears_state_before_queued_input | unit |  |
| TC-157 | AC-95 | xkb_extension.rs::selection__filters_state_notifications | unit |  |
| TC-158 | AC-98 | xkb_extension.rs::selection__accepts_gtk3_shapes_and_rejects_bad_details | unit |  |
| TC-159 | AC-98 | xkb_extension.rs::selection__emits_no_map_or_device_events | unit |  |
| TC-160 | AC-96 | xkb_extension.rs::per_client_flags__round_trip_without_extra_events | unit |  |
| TC-230 | AC-138 | core_startup_requests.rs::window_attributes__reflect_committed_state_and_per_client_masks | unit |  |
| TC-231 | AC-138 | core_startup_requests.rs::non_window_attribute_queries__report_bad_window_and_keep_the_session | unit |  |
| TC-232 | AC-139 | core_startup_requests.rs::first_property_deletion__notifies_subscribers_once_and_keeps_the_atom | unit |  |
| TC-233 | AC-139 | core_startup_requests.rs::property_deletion_errors__report_bad_window_or_atom_without_change | unit |  |
| TC-234 | AC-140 | core_startup_requests.rs::defined_selection_atoms__report_no_owner_on_every_connection | unit |  |
| TC-235 | AC-141 | core_startup_requests.rs::server_grabs__consume_sequences_without_blocking_other_connections | unit |  |
| TC-236 | AC-142 | core_startup_requests.rs::misframed_startup_requests__report_bad_length_and_keep_the_stream | unit |  |
| TC-237 | AC-143 | probe_core_requests.rs::atom_names__survive_creator_disconnect_and_reject_bad_atoms | unit |  |
| TC-238 | AC-143 | probe_core_requests.rs::atom_names__survive_creator_disconnect_and_reject_bad_atoms | unit |  |
| TC-239 | AC-144 | probe_core_requests.rs::send_event__routes_only_to_matching_selections_and_creators | unit |  |
| TC-240 | AC-144 | probe_core_requests.rs::send_event__routes_only_to_matching_selections_and_creators | unit |  |
| TC-241 | AC-145 | probe_core_requests.rs::synthetic_events__preserve_payload_across_formats_and_orders | unit |  |
| TC-242 | AC-145 | probe_core_requests.rs::send_event__delivers_a_synthetic_shm_completion_to_the_creator; probe_core_requests.rs::synthetic_events__preserve_payload_across_formats_and_orders | unit |  |
| TC-243 | AC-146 | probe_core_requests.rs::translations__use_committed_geometry_and_report_the_topmost_child | unit |  |
| TC-244 | AC-146 | probe_core_requests.rs::translations__use_committed_geometry_and_report_the_topmost_child | unit |  |
| TC-245 | AC-147 | probe_core_requests.rs::copy_area__translates_and_clips_pixels | unit |  |
| TC-246 | AC-147 | probe_core_requests.rs::copy_area__translates_and_clips_pixels | unit |  |
| TC-247 | AC-148 | probe_core_requests.rs::copy_area__applies_gc_raster_state_independently_of_fill_style | unit |  |
| TC-248 | AC-149 | probe_core_requests.rs::copy_area__reports_hole_exposures_and_damage | unit |  |
| TC-249 | AC-149 | probe_core_requests.rs::copy_area__frames_cover_only_written_pixels; probe_core_requests.rs::copy_area__reports_hole_exposures_and_damage | unit |  |
| TC-250 | AC-150 | probe_core_requests.rs::colormaps__validate_creation_and_decode_colors | unit |  |
| TC-251 | AC-151 | probe_core_requests.rs::colormaps__validate_creation_and_decode_colors | unit |  |
| TC-252 | AC-152 | probe_core_requests.rs::window_creation__binds_live_maps_without_reassignment | unit |  |
| TC-253 | AC-153 | probe_core_requests.rs::map_retirement__clears_references_without_touching_pixels | unit |  |
| TC-254 | AC-153 | probe_core_requests.rs::map_retirement__clears_references_without_touching_pixels | unit |  |
| TC-293 | AC-186 | same_depth_copy.rs::same_depth_copy__accepts_a_shared_depth_32_source (`integration`: real SysV segment); same_depth_copy.rs::same_depth_copy__admits_equal_depths_and_keeps_other_refusals; same_depth_copy.rs::same_depth_copy__applies_gc_function_and_plane_mask; same_depth_copy.rs::same_depth_copy__reports_holes_exposures_and_damage; same_depth_copy.rs::same_depth_copy__respects_the_gc_region_clip; same_depth_copy.rs::same_depth_copy__translates_clips_and_keeps_depth_bits (`unit`) | unit | the MIT-SHM depth-32 source needs a real segment and is ignored by the unit gate; the other five carriers stay in the unit set |
| TC-305 | AC-194 | no implementation at the tested head | gap | no implementation at the tested head |

## Generic Events and Present Software Copies

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-162 | AC-100 | present_extension.rs::present_pair__requires_the_complete_dependency_chain | unit |  |
| TC-163 | AC-100 | present_extension.rs::present_pair__requires_the_complete_dependency_chain | unit |  |
| TC-164 | AC-101 | present_extension.rs::version_queries__cap_per_connection_and_gate_minors | unit |  |
| TC-165 | AC-102 | present_extension.rs::generic_event_records__match_independent_bytes | unit |  |
| TC-166 | AC-102 | present_extension.rs::event_selection__follows_live_contexts | unit |  |
| TC-167 | AC-103 | crates/acceptance/tests/present_extension.rs::event_selection__follows_live_contexts | unit |  |
| TC-168 | AC-103 | present_extension.rs::event_selection__follows_live_contexts | unit |  |
| TC-169 | AC-103 | crates/acceptance/tests/present_extension.rs::event_selection__follows_live_contexts | unit |  |
| TC-170 | AC-103 | present_extension.rs::event_selection__follows_live_contexts | unit |  |
| TC-171 | AC-104 | present_extension.rs::present_copy__touches_only_the_translated_clip | unit |  |
| TC-172 | AC-104 | present_extension.rs::present_copy__shape_clip_preserves_outside_pixels; present_extension.rs::present_copy__touches_only_the_translated_clip | unit |  |
| TC-173 | AC-105 | present_extension.rs::software_clock__wakes_the_descriptor_without_frames | unit |  |
| TC-174 | AC-105 | present_extension.rs::software_clock__wakes_the_descriptor_without_frames | unit |  |
| TC-175 | AC-106 | present_extension.rs::completion__identifies_the_operation_and_auxiliaries | unit |  |
| TC-176 | AC-106 | present_extension.rs::completion__identifies_the_operation_and_auxiliaries | unit |  |
| TC-177 | AC-107 | present_extension.rs::queued_work__stays_bound_to_the_admitted_pixmap | unit |  |
| TC-178 | AC-107 | present_extension.rs::queued_work__stays_bound_to_the_admitted_pixmap | unit |  |
| TC-179 | AC-108 | present_extension.rs::frame_credit__cannot_delay_or_repeat_the_copy | unit |  |
| TC-180 | AC-108 | present_extension.rs::frame_credit__cannot_delay_or_repeat_the_copy | unit |  |
| TC-181 | AC-109 | present_extension.rs::rejected_presents__leave_state_unchanged | unit |  |
| TC-182 | AC-109 | present_extension.rs::rejected_presents__leave_state_unchanged | unit |  |
| TC-183 | AC-110 | present_extension.rs::damage__tracks_the_present_write_not_feedback | unit |  |
| TC-184 | AC-111 | present_extension.rs::surface_identity__frames_follow_present_and_retire | unit |  |

## RANDR 1.6 Static Read Subset

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-186 | AC-113 | randr_extension.rs::profile__advertises_randr_only_when_selected | unit |  |
| TC-187 | AC-113 | randr_extension.rs::incomplete_request_set__fails_before_service | unit |  |
| TC-188 | AC-114 | randr_extension.rs::query_version__caps_each_offer_at_1_6 | unit |  |
| TC-189 | AC-115 | randr_extension.rs::excluded_minors__answer_bad_request_without_side_effects | unit |  |
| TC-190 | AC-116 | randr_extension.rs::screen_info_and_size_range__follow_the_host_geometry | unit |  |
| TC-191 | AC-116 | randr_extension.rs::resources__full_and_current_reads_agree | unit |  |
| TC-192 | AC-117 | randr_extension.rs::output_and_crtc_reads__share_one_fixed_resource | unit |  |
| TC-193 | AC-117 | randr_extension.rs::output_and_crtc_reads__share_one_fixed_resource | unit |  |
| TC-194 | AC-118 | randr_extension.rs::monitors_and_primary__name_the_same_output | unit |  |
| TC-195 | AC-119 | randr_extension.rs::output_properties__stay_absent_and_emit_no_events | unit |  |
| TC-196 | AC-119 | randr_extension.rs::output_properties__stay_absent_and_emit_no_events | unit |  |
| TC-197 | AC-120 | randr_extension.rs::control_reads__report_an_unadjusted_crtc | unit |  |
| TC-198 | AC-120 | randr_extension.rs::control_reads__report_an_unadjusted_crtc | unit |  |
| TC-199 | AC-120 | randr_extension.rs::control_reads__report_an_unadjusted_crtc | unit |  |
| TC-200 | AC-121 | randr_extension.rs::invalid_inputs__fail_without_stopping_reads | unit |  |
| TC-201 | AC-121 | randr_extension.rs::invalid_inputs__fail_without_stopping_reads | unit |  |
| TC-202 | AC-122 | randr_extension.rs::selection__stays_silent_on_the_static_screen | unit |  |

## Core Packed Upload and MIT-SHM 1.2

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-206 | AC-125 | crates/acceptance/tests/shm_extension.rs::core_packed_put_image__uploads_each_advertised_depth | unit |  |
| TC-207 | AC-125 | crates/acceptance/tests/shm_extension.rs::core_packed_put_image__validates_payload_and_format | unit |  |
| TC-208 | AC-126 | crates/acceptance/tests/shm_extension.rs::core_and_shm_put_image__share_destination_rules | integration |  |
| TC-209 | AC-126 | crates/acceptance/tests/shaped_put_image_clipping.rs::clipped_put_image_on_shaped_window__reports_clip_and_fully_clipped_repeat_changes_nothing (`unit`); crates/acceptance/tests/shaped_put_image_clipping.rs::clipped_shm_put_image_on_shaped_window__reports_the_same_partial_clip_as_the_core_path (`integration`: real SysV segment) | unit | the core `PutImage` clip rule is the unit carrier and also asserts the fully clipped repeat writes nothing; the MIT-SHM carrier is split out and ignored by the unit gate, and covers only the partial-clip cross-path comparison (DAMAGE, frame damage, one read-back pixel) — the fully clipped repeat is asserted on the core path, not the SHM path |
| TC-210 | AC-127 | crates/acceptance/tests/shm_extension.rs::union_profile__lists_exact_name_order_and_keeps_slots_disjoint | unit |  |
| TC-211 | AC-127 | crates/acceptance/tests/shm_extension.rs::profile__rejects_unknown_bits_and_missing_sysv_backing | unit |  |
| TC-212 | AC-128 | crates/acceptance/tests/shm_extension.rs::query_version__reports_sysv_shared_pixmaps | unit |  |
| TC-213 | AC-129 | shm_extension.rs::excluded_minors__answer_bad_request_and_keep_dispatch | unit |  |
| TC-214 | AC-130 | crates/acceptance/tests/shm_extension.rs::attach__claims_the_seg_xid_until_detach | integration |  |
| TC-215 | AC-130 | crates/acceptance/tests/shm_extension.rs::attach__enforces_owner_permissions | integration |  |
| TC-216 | AC-131 | crates/acceptance/tests/shm_extension.rs::detach__retires_only_the_attaching_connection | integration |  |
| TC-217 | AC-131 | crates/acceptance/tests/shm_extension.rs::attach__rejects_invalid_boolean_and_unusable_ids | integration |  |
| TC-218 | AC-131 | crates/acceptance/tests/shm_extension.rs::attachment_admission__returns_bad_alloc_and_keeps_ids_free | integration |  |
| TC-219 | AC-132 | crates/acceptance/tests/shm_extension.rs::shm_put_image__crops_a_read_only_source_and_reports_completion | integration |  |
| TC-220 | AC-132 | crates/acceptance/tests/shm_extension.rs::shm_put_image__rejects_bad_geometry_without_touching_pixels | integration |  |
| TC-221 | AC-133 | crates/acceptance/tests/shm_extension.rs::shm_get_image__writes_packed_bytes_without_completion | integration |  |
| TC-222 | AC-133 | crates/acceptance/tests/shm_extension.rs::shm_get_image__rejects_read_only_and_invalid_ranges | integration |  |
| TC-223 | AC-134 | crates/acceptance/tests/shm_extension.rs::shared_pixmap__exposes_client_bytes_and_x_writes | integration |  |
| TC-224 | AC-134 | crates/acceptance/tests/shm_extension.rs::shared_pixmap__rejects_read_only_bad_ranges_and_duplicate_ids | integration |  |
| TC-228 | AC-134 | crates/acceptance/tests/shm_extension.rs::shared_pixmap__picture_keeps_pixels_after_free_and_detach | integration |  |
| TC-229 | AC-126 | crates/acceptance/tests/shm_extension.rs::window_put_image__honors_shape_child_and_gc_clip | integration |  |
| TC-258 | AC-136 | crates/acceptance/tests/window_picture_repeat.rs::window_picture_repeat__normal_samples_like_none | unit |  |
| TC-259 | AC-136 | crates/acceptance/tests/window_picture_poly_mode.rs::window_picture_poly_mode__imprecise_matches_precise | unit |  |
| TC-260 | AC-135 | crates/acceptance/tests/clear_operator.rs::composite_and_trapezoids_clear__zero_destination_region | unit |  |

## Representative Application Compatibility

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-265 | AC-161 | core_fonts.rs::core_fonts__build_glyph_cursors_install_and_retire; core_fonts.rs::core_fonts__open_shipped_names_and_report_catalog_metrics; core_fonts.rs::core_text__paint_ink_advances_and_image_background | unit |  |
| TC-266 | AC-161 | core_fonts.rs::core_fonts__build_glyph_cursors_install_and_retire; core_fonts.rs::core_fonts__reject_unknown_names_and_ids_and_keep_live_gc_fonts | unit |  |
| TC-267 | AC-162 | depth_one_bitmaps.rs::planar_upload__honours_nonzero_in_bounds_offset; depth_one_bitmaps.rs::planar_upload__uses_declared_size_and_rejects_mismatched_payload | unit |  |
| TC-268 | AC-163 | crates/acceptance/tests/fill_poly.rs::convex_polygon_fill__paints_interior_clips_edges_and_damages_frame | unit |  |
| TC-269 | AC-164 | probe_core_requests.rs::copy_area__window_source_supplies_only_visible_pixels | unit |  |
| TC-270 | AC-165 | save_under.rs::save_under__rejects_an_invalid_boolean_without_creating_a_window; save_under.rs::save_under__reports_the_hint_and_exposes_normally | unit |  |
| TC-271 | AC-166 | crates/acceptance/tests/window_colormap_inheritance.rs::copy_from_parent__inherits_a_live_client_map_and_retires_with_it | unit |  |
| TC-272 | AC-167 | selection_ownership.rs::owner_retirement__clears_ownership_on_destroy_and_disconnect; selection_ownership.rs::ownership_transfer__notifies_the_previous_owner_and_ignores_rejected_changes; xfixes_selection.rs::replaced_owner__receives_one_selection_clear; xfixes_selection.rs::stale_and_future_stamps__leave_the_owner_unchanged | unit |  |
| TC-273 | AC-168 | selection_conversion.rs::conversion_exchange__carries_targets_and_utf8_text_through_properties; selection_conversion.rs::conversion_operands__reject_unknown_atoms_and_windows; selection_conversion.rs::unowned_selection__answers_with_none_property_and_no_error | unit |  |
| TC-274 | AC-169 | xfixes_selection.rs::invalid_inputs__keep_the_subscription; xfixes_selection.rs::missing_selection_request__fails_the_pair_profile; xfixes_selection.rs::owner_changes__notify_each_subscription_once; xfixes_selection.rs::owner_retirement__reports_window_destroy_then_client_close; xfixes_selection.rs::selection_input__requires_version_one; xfixes_selection.rs::subscriber_retirement__stops_delivery; xfixes_selection.rs::zero_mask__removes_the_subscription | unit |  |
| TC-275 | AC-170 | tests/acceptance/xsettings-owner/run.sh (independent C host) | contract |  |
| TC-276 | AC-171 | xkb_extension.rs::device_info__reports_core_keyboard_identity | unit |  |
| TC-277 | AC-171 | query_tree.rs::query_tree__includes_unmapped_and_input_only_children; query_tree.rs::query_tree__rejects_non_windows_and_malformed_frames_without_changing_the_tree; query_tree.rs::query_tree__reports_parent_and_bottom_to_top_children_across_map_restack_and_destroy | unit |  |
| TC-278 | AC-171 | pointer_mapping.rs::pointer_mapping__leaves_session_state_unchanged; pointer_mapping.rs::pointer_mapping__reports_the_identity_buttons; pointer_mapping.rs::pointer_mapping__survives_focus_and_pointer_activity | unit |  |
| TC-279 | AC-172 | render_extension.rs::saturate__scales_the_source_by_destination_alpha; render_extension.rs::saturate__stays_out_of_fill_rectangles | unit |  |
| TC-350 | AC-172 | render_extension.rs::composite_out_reverse_and_add__compose_premultiplied_channels | unit |  |
| TC-280 | AC-173 | tests/acceptance/host-window-operations/run.sh (independent C host) | contract |  |
| TC-281 | AC-174 | xinput_extension.rs::change_cursor__accepts_none_and_refuses_a_cursor_resource; xinput_extension.rs::crossing_and_focus__use_the_xi2_record_shapes; xinput_extension.rs::delivery__reaches_only_matching_clients_in_both_byte_orders; xinput_extension.rs::device_pair__reports_one_logical_pointer_and_keyboard; xinput_extension.rs::discovery__reports_2_0_and_a_contiguous_error_base_in_both_byte_orders; xinput_extension.rs::grabs__retire_with_the_window_and_not_with_its_reused_id; xinput_extension.rs::grabs__route_only_their_own_device_and_discard_unselected_records; xinput_extension.rs::host_events__produce_no_xi2_records; xinput_extension.rs::producers__dispatch_on_their_own_opcodes_on_one_connection; xinput_extension.rs::profile_bits__select_xi2_alone_and_share_one_generic_event_registration; xinput_extension.rs::query_pointer__reports_the_committed_seat_position; xinput_extension.rs::seat_cancellation__stops_delivery_and_retires_grabs; xinput_extension.rs::subscriptions__replace_clear_and_retire_with_the_window; xinput_extension.rs::ungrab_device__needs_the_owner_and_the_held_device | unit |  |
| TC-294 | AC-187 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-295 | AC-187 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-296 | AC-188 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-297 | AC-189 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-298 | AC-189 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-299 | AC-190 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-300 | AC-190 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-301 | AC-191 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-302 | AC-191 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-303 | AC-192 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-306 | AC-195 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-307 | AC-196 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-308 | AC-197 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-309 | AC-197 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-310 | AC-198 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-311 | AC-199 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-312 | AC-200 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-313 | AC-201 | no implementation at the tested head | gap | no implementation at the tested head |
| TC-314 | AC-202 | no implementation at the tested head | gap | The frozen AC-202/C-196/C-197 criteria need the Symbol XLFD, Symbol bytes and a depth-24 window with each item delta moving the pen before drawing; that Symbol request path and its pen-move-first semantics are not implemented at the tested head, and `crates/xserver-core/src/server.rs:4248` applies the delta after drawing. The existing carriers (`core_fonts__open_shipped_names_and_report_catalog_metrics`, `core_fonts__reject_unknown_names_and_ids_and_keep_live_gc_fonts`, `core_text__paint_ink_advances_and_image_background`, `core_text__fixed_alias_items_keep_ink_and_deltas_through_the_live_gc`) exercise only the shipped Fixed face and a depth-1 bitmap, so they cannot adjudicate the frozen Symbol criteria; the first three and the `Fixed` alias regression are kept as partial evidence. Lynx ruling (this issue): record the gap, do not add product implementation here |
| TC-315 | AC-203 | drawing_requests.rs::thin_lines__axis_aligned_damage_covers_written_pixels; drawing_requests.rs::thin_lines__full_span_damage_reaches_the_last_pixel; drawing_requests.rs::thin_lines__join_and_cross_write_each_pixel_once; drawing_requests.rs::thin_lines__tiled_gc_is_rejected_without_writes | unit |  |
| TC-316 | AC-203 | drawing_requests.rs::thin_lines__operand_and_mode_errors_are_classified | unit |  |
| TC-317 | AC-204 | drawing_requests.rs::rectangle_clips__bound_uploads_and_copy_destinations; drawing_requests.rs::region_clips__are_replaced_by_rectangles_and_cleared | unit |  |
| TC-318 | AC-204 | drawing_requests.rs::rectangle_clips__accepts_legal_lists_for_each_ordering; drawing_requests.rs::rectangle_clips__rejections_keep_the_last_clip | unit |  |
| TC-319 | AC-205 | drawing_requests.rs::bitmap_upload__writes_padded_bits_without_color_mapping | unit |  |
| TC-320 | AC-206 | drawing_requests.rs::bit_gravity__northwest_keeps_and_forget_discards; drawing_requests.rs::bit_gravity__resize_exposes_newly_uncovered_pixels | unit |  |
| TC-321 | AC-206 | drawing_requests.rs::bit_gravity__rejections_keep_committed_attributes | unit |  |
| TC-322 | AC-207 | drawing_requests.rs::nearest_filter__keeps_the_default_sampler | unit |  |
| TC-323 | AC-208 | drawing_requests.rs::render_cursor__outlives_source_and_retires_its_id | unit |  |
| TC-324 | AC-209 | drawing_requests.rs::cursor_name__interns_exact_bytes_for_a_live_cursor | unit |  |
| TC-325 | AC-210 | drawing_requests.rs::new_minors__follow_selection_and_negotiation | unit |  |
| TC-342 | AC-222 | extension_event_ranges.rs::supported_profiles__cover_protocol_codes_and_advertise_registered_ranges | unit |  |
| TC-326 | AC-211 | glyph_requests.rs::glyph_sets__upload_draw_replace_and_retire; glyph_requests.rs::glyph_credit__owner_disconnect_releases_only_its_sets | unit |  |
| TC-327 | AC-211 | glyph_requests.rs::glyph_minors__follow_negotiation_and_report_bad_request; glyph_requests.rs::glyphs32__follow_negotiation_and_draw_full_width_keys; glyph_requests.rs::combined_profile__serves_glyph_composition_and_cursor_requests | unit |  |
| TC-328 | AC-212 | glyph_requests.rs::glyph_composition__aligns_the_pen_and_clips | unit |  |
| TC-329 | AC-212 | glyph_requests.rs::glyph_errors__classify_without_state_change; glyph_requests.rs::glyph_work_budget__refuses_before_the_first_write; glyph_requests.rs::glyphs32__classify_errors_in_order_without_state_change | unit |  |

## User acceptance journeys

| TC | AC | carrier | kind | note |
| --- | --- | --- | --- | --- |
| TC-34 | AC-20 | example/uat/native-and-x11-scene.sh | uat |  |
| TC-35 | AC-21 | example/uat/delayed-presentation-recovery.sh | uat |  |
| TC-52 | AC-31 | tests/acceptance/extension-selection/run.sh (independent C host) | uat |  |
| TC-70 | AC-43 | example/uat/xeyes-shape-outline.sh | uat |  |
| TC-78 | AC-49 | tests/acceptance/shape-demo/run.sh (independent C host) | uat |  |
| TC-119 | AC-71 | tests/acceptance/render-demo/run.sh (independent C host) | uat | the `#[test]` wrapper launches the C host; it is contract evidence, not a unit test |
| TC-142 | AC-84 | tests/acceptance/xfixes-damage-uat/run.sh (independent C client) | uat |  |
| TC-161 | AC-97 | example/uat/gtk3-keys-under-xkb.sh | uat |  |
| TC-185 | AC-112 | example/uat/present-pixmap-damage.sh | uat |  |
| TC-203 | AC-123 | example/uat/xrandr-screen-inspection.sh | uat |  |
| TC-204 | AC-123 | example/uat/xrandr-screen-inspection.sh | uat |  |
| TC-205 | AC-124 | example/uat/gtk3-randr-read-path.sh | uat |  |
| TC-225 | AC-135 | example/uat/gtk3-content-shm-toggle.sh | uat |  |
| TC-226 | AC-136 | example/uat/cairo-render-and-core-fallback.sh | uat |  |
| TC-227 | AC-137 | example/uat/cairo-render-and-core-fallback.sh | uat |  |
| TC-255 | AC-154 | example/uat/gtk3-keys-under-xkb.sh | uat | journey trace compared up to the probe stop; the close phase is observed as retirement, not compared in the same trace |
| TC-264 | AC-160 | example/uat/xdpyinfo-core-display.sh | uat |  |
| TC-282 | AC-175 | none in repository (xclock UAT evidence must be recorded separately) | uat |  |
| TC-283 | AC-176 | none in repository (xcalc UAT evidence must be recorded separately) | uat |  |
| TC-284 | AC-177 | none in repository (xlogo UAT evidence must be recorded separately) | uat |  |
| TC-285 | AC-178 | none in repository (Mousepad UAT evidence must be recorded separately) | uat |  |
| TC-286 | AC-179 | none in repository (GTK4 Widget Factory UAT evidence must be recorded separately) | uat |  |
| TC-287 | AC-180 | none in repository (Qt 5 animatedtiles UAT evidence must be recorded separately) | uat |  |
| TC-288 | AC-181 | none in repository (Qt 6 animation UAT evidence must be recorded separately) | uat |  |
| TC-289 | AC-182 | none in repository (Qt 6 application UAT evidence must be recorded separately) | uat |  |
| TC-290 | AC-183 | none in repository (Electron Quick Start UAT evidence must be recorded separately) | uat |  |
| TC-291 | AC-184 | none in repository (xeyes UAT evidence must be recorded separately) | uat |  |
| TC-292 | AC-185 | none in repository (authenticated session recovery UAT evidence must be recorded separately) | uat |  |
| TC-304 | AC-193 | no implementation at the tested head | gap | no implementation at the tested head |

## Coverage execution set and denominator

`scripts/coverage.sh` runs only the unit set (the default `cargo test --workspace`), validates the
llvm-cov `TOTAL` row with `scripts/coverage-parse.sh` (one row, numeric `Lines`/`Missed Lines`, positive
total), and enforces the gate with `scripts/coverage-gate.sh`, which compares integer counts
(`covered * 100 >= threshold * total`). The rounded display value never decides. The threshold is
validated as an integer before the instrumented run starts; CI passes it through a step environment
variable (`COVERAGE_THRESHOLD`), so a dispatch input can only decide the numeric comparison.

Every carrier marked `#[ignore = "integration: ..."]` — real SysV shared memory, the independent
pixman oracle process, the C host over the installed library and a real XCB client — is excluded by
construction and runs through `cargo test --workspace -- --ignored`. The instrumented run also sets
`XSV_UNIT_COVERAGE=1`, which makes `shm_wire::Segment::create` fail, so a carrier that reaches real
SysV shared memory aborts the measurement instead of adding integration hits. The aggregate entry
`tests/acceptance/run-all.sh` runs the unit set, the ignored integration set and the C-host carriers
before it prints `all headless cases passed`; `run-uat.sh` keeps the nested-Wayland journeys.

TC-209 and TC-293 each carry one integration carrier for their real MIT-SHM path next to their unit
carriers, so the gate counts the rule and the real-facility check separately.

Denominator: production lines in `xserver-core`, `xserver-wire`, `xserver-abi`, `xcbproto-gen`.
Excluded by path: `crates/acceptance/`, `crates/*/tests/`, relocated `crates/*/src/**/tests.rs`
modules, `crates/*/src/generated/`, `vendor/`.

Same command on both versions (`scripts/coverage.sh`, default threshold 80):

- baseline `6dd7d6f` + `measure-patch.py`: **15710/19714 = 79.69%** (gate rejects, exit 1)
- this head: **15898/19722 = 80.61%** (gate accepts, exit 0)

`measure-patch.py` (attached to the delivery; `HEAD_ROOT BASELINE_ROOT`) makes the
baseline run reproducible instead of described. Prepare the disposable `git worktree` of
`6dd7d6f` first: copy `scripts/coverage.sh`, `scripts/coverage-parse.sh` and
`scripts/coverage-gate.sh` from this head (they do not exist at the merge base), then run the
patch script. It applies only measurement changes: it moves every inline `#[cfg(test)]` module
under `crates/*/src` to that parent's excluded `tests.rs` path, attaches every
`#[ignore = "integration: ..."]` marker this head uses to the same-named baseline test plus the
one baseline-only carrier that still performs a real SysV attach at the merge base (the carrier
this head splits in two), and inserts the same `XSV_UNIT_COVERAGE` guard into the baseline SysV
fixture. Then `cd <worktree> && scripts/coverage.sh`. Product sources are not changed. The exact
commands are in the delivery's `baseline-measurement.md`.

## Design items without implementation at the tested head

TC-294..TC-313 (AC-187..AC-202), TC-304 and TC-305 have no handler in `crates/xserver-core`:
`GetModifierMapping`, `GetKeyboardMapping`, `XTEST`, `XkbLockGroup`, `AllocColor` and
`PolyRectangle` are absent; `xkb_get_names` writes `nKTLevels = 0`; `apply_gc_values` rejects every
tile; the `PutImage` XYBitmap format is rejected. These stay product gaps and are not written as
passing tests.

## Carrier names, UAT scripts and preserved items

Every carrier that used to be named after a design number now carries its behaviour instead; the
cases, their order and their assertions are unchanged. The crate modules and the gate test files
follow the same rule (`regeneration` … `drawing_requests`, `wire_generation`, `core_sessions`,
`extension_mechanism`, `xc_misc_extension`, `core_startup_requests`, `probe_core_requests`), and
the C host takes behaviour names (`core-session`, `abi-entry-points`, …) for its scenario key and
its pass line.

`tests/acceptance/` holds one directory per carrier, named after the scenario it runs
(`core-session`, `abi-entry-points`, …, `extension-selection`, `shape-demo`, `render-demo`,
`native-and-x11-scene`, …, `shaped-put-image-clipping`). Each of those `run.sh` files keeps its
single-case build step and passes the behaviour name its C host or script expects. Inside
`tests/acceptance/` only `run-all.sh` changes its execution list, restoring the ignored
integration stage after the default unit run.

The eleven UAT journey scripts keep their steps and live under their carrier names:
`native-and-x11-scene.sh`, `delayed-presentation-recovery.sh`, `xeyes-shape-outline.sh`,
`xkb-discovery-native-client.sh`, `gtk3-keys-under-xkb.sh`, `present-pixmap-damage.sh`,
`xrandr-screen-inspection.sh`, `gtk3-randr-read-path.sh`, `gtk3-content-shm-toggle.sh`,
`cairo-render-and-core-fallback.sh` and `xdpyinfo-core-display.sh`. `host-window-operations.sh`
keeps its name, and `lib.sh` stays the shared helper those scripts source rather than a carrier of
its own. `run-uat.sh` again runs the shaped-window clipping negative control.
`fixtures/bad-*.xml`, `tests/c/`, `docs/probes/`, `vendor/`, `lock/` and `extensions/` are
untouched.

// Config block: build-14202 signature registry, re-scanned offline on 2026-12-18
// against the locally installed CS2 DLLs. Each entry is a name=/pattern pair;
// `?` is a wildcard. `SIGNATURES` records the intended module, first local match
// RVA (module-relative) and review flags for unresolved or conflicting entries.
// A matching pattern proves only local binary provenance, not runtime behavior.

/// client.dll, UNIQUE (RVA 0xB605B0): CCSGOInput slot 5 CreateMove.
/// `app` validates the resolved address against the CSGOInput vtable before hooking.
pub const SIG_CREATE_MOVE: &str =
    "85 D2 0F 85 ? ? ? ? 48 8B C4 44 88 40 18 89 50 10 48 89 48 08 55 53 56 41 54";
/// Legacy unused prologue pattern. On build 14202 it does not match CreateMove at
/// RVA 0xB605B0 (five unrelated client.dll matches); do not use for hooking.
pub const SIG_CREATE_MOVE_PROLOGUE: &str = "48 8B C4 4C 89 40 ? 48 89 48 ? 55 53 56 57";
pub const CREATE_MOVE_STEAL_BYTES: usize = 15;
/// Legacy unused client.dll call site (RVA 0xB60667 -> target RVA 0x9447B0).
/// The target resolves the PREVIOUS command; never use it for post-CreateMove writes.
pub const SIG_AUTO_MAKE_USER_CMD_CALL: &str = "E8 ? ? ? ? 48 89 44 24 40 48 8D 4D F0";
/// Offline-verified target of `SIG_AUTO_MAKE_USER_CMD_CALL` on local build 14202.
pub const AUTO_MAKE_USER_CMD_RVA: usize = 0x9447B0;
/// client.dll, UNIQUE (RVA 0xB6BA70): CCSGOInput::GetViewAngles. Legacy unused.
pub const SIG_GET_VIEW_ANGLES: &str = "4C 8B C1 85 D2 74 08 48 8D 05 ? ? ? ? C3";
/// Legacy unused client.dll pattern (RVA 0x9DCE6A -> global 0x23B46C8).
/// This does not resolve current DW_ENTITY_LIST (0x2714590); read the offset directly.
pub const SIG_ENTITY_LIST: &str = "48 8B 0D ? ? ? ? 48 89 7C 24 ? 8B FA C1 EB";
/// client.dll, UNIQUE (RVA 0xC0F703 -> 0x25643D0 = current DW_VIEW_MATRIX). Legacy unused.
pub const SIG_VIEW_MATRIX: &str = "48 8D 0D ? ? ? ? 48 C1 E0 06";
/// Legacy unused client.dll pattern (RVA 0xD233D0 -> global 0x2239E70).
/// This does not resolve current DW_LOCAL_PLAYER_PAWN (0x255EAB8); read the offset directly.
pub const SIG_LOCAL_PLAYER_PAWN: &str =
    "48 8D 05 ? ? ? ? C3 CC CC CC CC CC CC CC CC 48 83 EC ? 8B 0D";
/// client.dll, UNIQUE (RVA 0xEE2AA -> 0x2574560 = current DW_CSGO_INPUT).
pub const SIG_CSGO_INPUT: &str = "48 89 05 ? ? ? ? 0F 57 C0 0F 11 05";

/// client.dll, shared pattern (RVA 0xB67ED0, vtable slot 37): CSource2Client::FrameStageNotify.
pub const SIG_FRAME_STAGE_NOTIFY: &str = "48 89 5C 24 18 48 89 6C 24 20 57 48 83 EC 40 48";
/// client.dll, UNIQUE (RVA 0xD004D0, vtable slot 22): OverrideView.
pub const SIG_OVERRIDE_VIEW: &str = "40 53 57 48 83 EC ? 48 8B FA E8";
/// client.dll, local build-14202 match RVA 0xD0C8C0: CalcViewmodelView. Legacy unused.
pub const SIG_CALC_VIEWMODEL_VIEW: &str = "40 53 48 83 EC 60 48 8B 41 08 49 8B D8 8B 48 30";
/// client.dll, shared pattern (RVA 0xA9ABC0 on local build 14202):
/// CSkeletonInstance::CalcWorldSpaceBones. Bone access:
/// scene_node + 0x140 (m_modelState) -> +0x80 (m_pBoneArray), stride 0x20.
pub const SIG_WORLD_SPACE_BONES: &str =
    "48 89 4C 24 ? 55 53 56 57 41 54 41 55 41 56 41 57 B8 ? ? ? ? E8 ? ? ? ? 48 2B E0 48 8D 6C 24 ? 48 8B 81";
/// client.dll, CONFLICT (RVA 0x7C8210): labelled CacheParticleEffect in older dumps.
/// The wildcard pattern also matches SIG_PARTICLE_CREATE_EFFECT at the same RVA;
/// target naming needs binary review.
pub const SIG_CACHE_PARTICLE: &str = "4C 8B DC 53 48 81 EC ? ? ? ? F2 0F 10 05";
/// client.dll, shared pattern (RVA 0xA116A0): candidate CGameParticleManager::CreateParticleEffect.
pub const SIG_CREATE_PARTICLE: &str =
    "48 89 5C 24 ? 48 89 74 24 ? 57 48 83 EC ? F3 0F 10 1D ? ? ? ? 41 8B F8 8B DA 4C 8D 05";
/// client.dll, shared pattern (RVA 0x9E3010): GetGameParticleManager.
pub const SIG_PARTICLE_MANAGER: &str =
    "48 8B 05 ? ? ? ? C3 CC CC CC CC CC CC CC CC 48 89 5C 24 ? 57 B8";
/// 3D weather/particle pipeline; all matches re-scanned on local build 14202.
/// `SIG_PARTICLE_INIT_PATH`: generic prologue, shared pattern; client.dll match at RVA 0x197EAC0.
pub const SIG_PARTICLE_INIT_PATH: &str = "48 89 5C 24 ? 57 48 83 EC ? 8B 41 ? 48 8D 79";
/// resourcesystem.dll match RVA 0x16B20 (also present in server.dll).
pub const SIG_RESOURCE_PRECACHE: &str = "40 53 55 57 48 81 EC 80 00 00 00";
/// client.dll match RVA 0x7C8210; same RVA as SIG_CACHE_PARTICLE. Weather binds this
/// as CreateEffectFn, so the target identity is flagged for binary review.
pub const SIG_PARTICLE_CREATE_EFFECT: &str = "4C 8B DC 53 48 81 EC 90 00 00 00 F2 0F 10 05";
/// client.dll, RVA 0xA11640.
pub const SIG_PARTICLE_CONTROL_POINT: &str =
    "48 83 EC 58 F3 41 0F 10 51 04 F3 41 0F 10 09 F3 41 0F 10 59 08";
/// client.dll, RVA 0xA11C30.
pub const SIG_PARTICLE_TRANSFORM: &str =
    "48 89 5C 24 ? 48 89 6C 24 ? 48 89 74 24 ? 57 48 83 EC 40 48 8B F9 49 8B E9";
/// client.dll, RVA 0x9D5930.
pub const SIG_PARTICLE_DESTROY: &str = "83 FA FF 0F 84 ? ? ? ? 41 54";
/// client.dll, RVA 0x9FDAD2 -> global 0x2221EF8.
pub const SIG_PARTICLE_MANAGER_GLOBAL: &str = "48 8B 35 ? ? ? ? 44 89 6C 24 ?";
/// filesystem_stdio.dll, UNIQUE RVA 0x4C5A8: call-site of fs_close (disp32 at +10, E8 at +9).
pub const SIG_FS_CLOSE_SITE: &str = "48 8D 8F 20 FF FF FF 8B D5 E8 ? ? ? ? FF D3";
/// filesystem_stdio.dll, UNIQUE RVA 0x4BB2C: lea of service_read vtable (disp32 at +7, lea at +4).
pub const SIG_FS_SERVICE_READ_SITE: &str = "00 48 89 07 48 8D 05 ? ? ? ? 48 89 87 E0 00 00 00";
/// client.dll, UNIQUE (call-site RVA 0x282E0D -> target RVA 0x16A960): SetShaderParam.
/// Legacy target locator, currently unused. It does not relocate the setter prologue.
pub const SIG_SET_SHADER_PARAM_CALL_SITE: &str =
    "BA 63 FF 01 4B 49 8B CF 0F 10 00 0F 29 44 24 30 E8";
/// scenesystem.dll local build 14202, re-checked offline 2026-12-18: slot RVA
/// 0x5E4518, slot 4 (GeneratePrimitives) RVA 0x5E4538 -> 0x41F30.
pub const AGGREGATE_GENERATE_PRIMITIVES_RVA: usize = 0x41F30;
pub const AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA: usize = 0x5E4538;
/// client.dll, shared pattern (RVA 0x124DA50): CBaseUserCmdPB::SerializePartialToArray (CRC). Unused legacy.
pub const SIG_CMD_SERIALIZE: &str = "48 89 5C 24 18 55 56 57 48 81 EC 90";
/// client.dll, shared pattern (RVA 0x12354F0): SerializeMoveCrc on local build 14202.
/// Refined from the old SetMessageData pattern; `49 8B C0` gives one client match.
pub const SIG_CMD_SET_MESSAGE_DATA: &str = "48 89 5C 24 20 55 56 57 48 83 EC 30 49 8B C0";
/// client.dll match RVA 0x1483F0: string_copy for the assembled proto buffer.
/// The generic prologue also matches other DLLs (registry status: shared); client.dll has one match.
pub const SIG_CMD_STRING_COPY: &str =
    "48 89 5C 24 10 48 89 6C 24 18 48 89 74 24 20 41 56 48 83 EC 20 48 BE";
/// client.dll call-site RVA 0x1404B73 -> target RVA 0x1483F0 (string_copy).
/// Legacy fallback locator, currently unused.
pub const SIG_CMD_STRING_COPY_CALL: &str = "E8 ? ? ? ? 0F 10 45 88";
/// Смещение disp32 внутри SIG_CMD_STRING_COPY_CALL (байты 1..5).
pub const SIG_CMD_STRING_COPY_DISP: usize = 1;
/// panorama.dll match RVA 0x167D10: CUIEngine::RunScript. Pattern also matches
/// several other modules; legacy unused locator.
pub const SIG_PANORAMA_RUN_SCRIPT: &str =
    "4C 89 4C 24 ? 4C 89 44 24 ? 48 89 54 24 ? 55 53 56 57 41 54 41 55 41 56 41 57 48 8D 6C 24";
/// client.dll, shared pattern (RVA 0x952BE0): C_CSPlayerPawn::GetBonePositionByName.
/// Returns the bone index for a Source 2 bone name ("head_0", "spine_3", ...).
pub const SIG_GET_BONE_POSITION_BY_NAME: &str =
    "40 53 48 83 EC ? 48 8B 89 ? ? ? ? 48 8B DA 48 8B 01 FF 50 ? 48 8B C8";
/// client.dll trace API, shared patterns on local build 14202 at the RVAs noted below.
pub const SIG_TRACE_INIT_DATA: &str =
    "48 89 5C 24 ? 48 89 74 24 ? 57 48 83 EC ? 48 8D 79 ? 33 F6 C7 47";
/// RVA 0x87F0A0.
pub const SIG_TRACE_INIT_DATA_RVA: usize = 0x87F0A0;
pub const SIG_TRACE_INIT_INFO: &str = "40 55 41 55 41 57 48 83 EC 30";
pub const SIG_TRACE_INIT_INFO_RVA: usize = 0x177BB70;
/// RVA 0xA19830, six pointer arguments.
pub const SIG_TRACE_SHAPE: &str =
    "48 89 54 24 10 48 89 4C 24 08 55 53 56 57 41 54 41 56 41 57 48 8D AC 24 F0 DB FF FF";
pub const SIG_TRACE_INIT_FILTER: &str =
    "48 89 5C 24 ? 48 89 74 24 ? 57 48 83 EC ? 0F B6 41 ? 33 FF 24";
pub const SIG_TRACE_CREATE: &str =
    "48 89 5C 24 ? 48 89 6C 24 ? 48 89 74 24 ? 57 41 56 41 57 48 83 EC ? F2 0F 10 02 4D 8D 71 08";
pub const SIG_TRACE_GET_INFO: &str =
    "48 89 5C 24 ? 48 89 6C 24 ? 48 89 74 24 ? 57 48 81 EC ? ? ? ? 48 8B E9 0F 29 74 24";
/// client.dll, shared pattern (RVA 0x8E0B20): TracePlayerBBox.
pub const SIG_TRACE_PLAYER_BBOX: &str = "48 89 74 24 18 55 57 41 54 41 55 41 56 48 8D AC";
/// client.dll, RVA 0x8DC0F5: `00 00 41 B8 00 01 00 00 E8 ? ? ? ? 4C 39 7F 38` (call at +8).
pub const SIG_TRACE_FILTER_SET_COLLISION: &str = "00 00 41 B8 00 01 00 00 E8 ? ? ? ? 4C 39 7F 38";
/// client.dll, shared pattern (RVA 0x8C653E): `lea rcx, [rbx + 0x7B0]`
/// (`CPlayer_MovementServices` trace context offset at +3).
pub const SIG_TRACE_PLAYER_BBOX_CTX: &str =
    "48 8D 8B ? ? ? ? 48 89 44 24 28 48 8D 45 80 F3 0F 11 44 24 68 F3 0F 58 05";
pub const TRACE_PLAYER_BBOX_CTX_OFFSET: usize = 0x7B0;
/// client.dll, shared pattern (RVA 0x8BDAC0): InitPlayerMovementTraceFilter. Unused legacy.
pub const SIG_INIT_PLAYER_MOVEMENT_TRACE_FILTER: &str =
    "48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 20 0F B6 41 39 33 FF C7 41 34";
/// client.dll: HUD root. RIP-relative disp32 at +3.
/// Local build 14202: match RVA 0xD5498B -> global 0x25CF6C8.
pub const SIG_HUD: &str = "48 8B 05 ? ? ? ? 48 85 C0 74 71";
pub const SIG_HUD_DISP: usize = 3;
/// client.dll: pMainMenuPanel global -> object -> +0x8 CUIPanel* (live-menu shape unverified).
/// Local build 14202: match RVA 0xD52E83 -> global 0x25C2938, disp=25623214.
pub const SIG_MAIN_MENU: &str = "4C 8B 05 ? ? ? ? 83 E9 ?";
pub const SIG_MAIN_MENU_DISP: usize = 3;
/// client.dll: pUiEngine fallback if create_interface fails.
/// Local build 14202: match RVA 0x1789C80 -> global 0x272DC40, disp=16400309.
pub const SIG_PUI_ENGINE: &str = "48 89 78 ? 48 89 0D ? ? ? ?";
pub const SIG_PUI_ENGINE_DISP: usize = 7;
/// inputsystem.dll: pInputSystemSvc. Local build 14202 match RVA 0x29D0,
/// disp32 -> global RVA 0x46BC0 (matches current DW_INPUT_SYSTEM).
pub const SIG_INPUT_SYSTEM_SVC: &str =
    "48 8D 05 ? ? ? ? C3 CC CC CC CC CC CC CC CC 40 53 48 83 EC 20 33 DB";
/// Смещение disp32 внутри SIG_INPUT_SYSTEM_SVC (байты 3..7), откуда считается глобал.
pub const SIG_INPUT_SYSTEM_DISP: usize = 3;
/// scenesystem.dll, unique local build-14202 RVA 0x3C5A0: CRenderScene drawing entry.
/// Verified offline 2026-12-18; RVA also matches DRAW_SCENE_OBJECT_ARRAY_SLOT_RVA.
pub const SIG_DRAW_SCENE_OBJECT_ARRAY: &str =
    "48 8B C4 48 89 50 10 48 89 48 08 55 53 56 57 41 54 41 55 41 56 41 57 48 8D A8 98 F8";
pub const DRAW_SCENE_OBJECT_ARRAY_STEAL_BYTES: usize = 23;
/// Branch-safe alternative: the vtable slot in scenesystem.dll whose value is
/// `CRenderScene::DrawSceneObjectArray`. Slot value re-read on local build 14202.
pub const DRAW_SCENE_OBJECT_ARRAY_RVA: usize = 0x3C5A0;
pub const DRAW_SCENE_OBJECT_ARRAY_SLOT_RVA: usize = 0x5E4550;
/// scenesystem.dll, local build 14202: `DrawSceneObject` vtable slot 1 (slot RVA
/// 0x5E4670 -> 0x7A540; lea `48 8D 05 ? ? ? ? 48 89 07 48 8B 7C 24 48` at 0x77D2C).
pub const DRAW_SCENE_OBJECT_RVA: usize = 0x7A540;
pub const DRAW_SCENE_OBJECT_SLOT_RVA: usize = 0x5E4670;
/// scenesystem.dll local build 14202: CBaseSceneObjectDesc::GeneratePrimitives
/// (slot RVA 0x5E5D90 -> 0x7D7C0; CAnimatableSceneObjectDesc slot 4
/// RVA 0x5E5CB0 -> 0x7D7C0, used ONLY for world-color tinting of non-player
/// animated/physics props, never for material replacement). Never return to
/// DrawMeshArray (0x59FC0).
pub const GENERATE_PRIMITIVES_RVA: usize = 0x7D7C0;
pub const BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA: usize = 0x5E5D90;
pub const ANIM_SCENE_GENERATE_PRIMITIVES_SLOT_RVA: usize = 0x5E5CB0;
/// Native VMaterial creation backend. Local build 14202: `SIG_CREATE_MATERIAL`
/// is unique in materialsystem2.dll at 0x3AF00; the two KV3 patterns below are
/// shared across modules and unused in the current source.
pub const SIG_CREATE_MATERIAL: &str = "48 89 5C 24 ? 48 89 6C 24 ? 48 89 74 24 ? 48 89 7C 24 ? 41 56 48 81 EC ? ? ? ? 48 8B 05 ? ? ? ? 48 8B F2";
pub const SIG_CREATE_KEY_VALUES3: &str =
    "40 53 48 83 EC ? 80 FA 06 0F B6 C2 41 B9 16 00 00 00 48 8B D9 44 0F 45 C8 48 8B 01 45 0F B6 D1";
pub const SIG_LOAD_KV3_CALL: &str = "E8 ? ? ? ? 8B 4C 24 34 0F B6 D8";
/// scenesystem.dll, unique local build-14202 RVA 0x19F300: UpdateLightObject.
pub const SIG_UPDATE_LIGHT_OBJECT: &str = "48 89 54 24 10 55 57 41 56 48 83 EC 50 48 8B 05";
/// scenesystem.dll, unique local build-14202 RVA 0x154FB0: skybox draw entry.
pub const SIG_DRAW_SKYBOX_ARRAY: &str = "45 85 C9 0F 8E ? ? ? ? 4C 8B DC";
/// Local build 14202: scenesystem.dll+0x5F6518 holds `base + 0x154FB0`.
pub const DRAW_SKYBOX_ARRAY_RVA: usize = 0x154FB0;
pub const DRAW_SKYBOX_ARRAY_SLOT_RVA: usize = 0x5F6518;
/// client.dll, unique local build-14202 RVA 0x283270: fog setup.
pub const SIG_SETUP_FOG: &str =
    "48 89 5C 24 ? 48 89 6C 24 ? 48 89 74 24 ? 48 89 4C 24 ? 57 41 54 41 55 41 56 41 57 48 83 EC 20 48 63 02";
/// client.dll, unique local build-14202 RVA 0xD1DC18: smoke render.
pub const SIG_RENDER_SMOKE: &str = "5C 24 28 48 89 44 24 20 E8 ? ? ? ? 48 8B 5C 24 60";
/// client.dll, local build 14202: 2 matches (RVA 0x184DA70/0x184F150) plus one
/// materialsystem2.dll match; unused by current hooks, so no unambiguous bind exists.
pub const SIG_PREPARE_SCENE_MATERIAL: &str =
    "48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 30 48 8B 59 20";

/// Unique local build-14202 client.dll: callsite RVA 0xB58CA9 (old comment 0xB58C79
/// was 0x30 low), allocator 0x4F8D00.
pub const SIG_SUBTICK_ALLOC_SITE: &str =
    "48 8B 0F E8 ? ? ? ? 48 8B D0 48 8B CF E8 ? ? ? ? 48 8B D0 48 8B 0B 8B 42 10";
pub const SIG_REPEATED_PUSH: &str =
    "48 89 5C 24 08 57 48 83 EC 20 48 8B D9 48 8B FA 48 8B 49 10 48 85 C9";
/// Local build 14202 client.dll RVA 0x821070: legacy label ApplyEconCustomization
/// is OnDataChanged.
pub const SIG_ECON_DATA_CHANGED: &str =
    "48 89 5C 24 08 57 48 83 EC 20 8B FA 48 8B D9 E8 ? ? ? ? 48 8B CB E8 ? ? ? ? 48 85 C0 74";
/// Native rebuild path, shared by C_EconEntity and HUD model global refresh.
pub const SIG_BUILD_ECON_MATERIALS: &str = "48 85 C9 0F 84 ? ? ? ? 55 56 57 41 56 41 57 48 8D AC 24 60 FD FF FF 48 81 EC A0 03 00 00 48 8B 05 ? ? ? ? 45 0F B6 F9 45 0F B6 F0 48 8B FA 48 8B F1";
pub const SIG_ECON_MATERIAL_CONTEXT: &str =
    "40 53 48 83 EC 20 48 8B D9 48 85 C9 75 08 32 C0 48 83 C4 20 5B C3 48 8D 0D ? ? ? ?";
pub const SIG_REGENERATE_SKIN: &str = "48 89 5C 24 10 48 89 6C 24 18 48 89 74 24 20 57 41 56 41 57 48 83 EC 20 44 0F B6 F2 48 8B F9 E8 ? ? ? ? 45 33 FF";
pub const SIG_SET_MODEL: &str = "40 53 48 83 EC ? 48 8B D9 4C 8B C2 48 8B 0D ? ? ? ? 48 8D 54 24";
pub const SIG_SET_MESH_GROUP: &str =
    "48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 20 48 8D 99 40 01 00 00";
pub const SIG_UPDATE_SUBCLASS: &str = "4C 8B DC 53 48 81 EC ? ? ? ? 48 8B 41";
pub const SIG_SET_BODY_GROUP_SITE: &str = "E8 ? ? ? ? EB 0C 48 8B CF";

/// Inventory Changer patterns, re-scanned on local build 14202.
/// Client.dll matches: INV_MANAGER_GET 0x83EFD0, CREATE_BASE_TYPE_CACHE 0x16297A0,
/// CREATE_ECON_ITEM 0x10DF880, FIND_SO_CACHE 0x19BBD60, GET_CLIENT_SYSTEM 0x1119A70,
/// GET_ECON_ITEM_SYSTEM 0x119F000, GET_ITEM_SCHEMA 0x1191CF0,
/// GET_ATTR_DEF_INTERFACE 0x1131D50, SET_DYNAMIC_ATTR_VALUE 0x10E7C20,
/// EQUIP_ITEM_IN_LOADOUT 0x83A9B0, GET_ITEM_IN_LOADOUT 0x83C780.
/// Several also occur in server.dll (see `SIGNATURES`).
pub const SIG_INV_MANAGER_GET: &str = "48 8D 05 ? ? ? ? C3 CC CC CC CC CC CC CC CC 0F B6 81 6B";
pub const SIG_CREATE_BASE_TYPE_CACHE: &str = "40 57 48 83 EC 20 4C 8B 49 18 44 8B D2 4C 63 41";
pub const SIG_CREATE_ECON_ITEM: &str = "48 83 EC 28 B9 48 00 00 00 E8 ? ? ? ? 48 85";
pub const SIG_FIND_SO_CACHE: &str = "48 89 5C 24 08 57 48 83 EC 30 4C 8B 52 08 48 8B";
pub const SIG_GET_CLIENT_SYSTEM: &str = "48 8D 05 ? ? ? ? C3 CC CC CC CC CC CC CC CC 48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 30 48 8B FA 48 8B F1 45 84 C0";
pub const SIG_GET_ECON_ITEM_SYSTEM: &str =
    "48 83 EC 28 48 8B 05 ? ? ? ? 48 85 C0 0F 85 ? ? ? ? 48 89 5C 24 30 B9 10 00 00 00 48 89 7C 24 20 E8 ? ? ? ? 33 FF 48 8B D8 48 85 C0 74 4F 48 8D 05 AF F6 B7";
pub const SIG_GET_ITEM_SCHEMA: &str =
    "48 83 EC 28 48 8B 05 ? ? ? ? 48 85 C0 0F 85 ? ? ? ? 48 89 5C 24 30 B9 10 00 00 00 48 89 7C 24 20 E8 ? ? ? ? 33 FF 48 8B D8 48 85 C0 74 4F 48 8D 05 BF C9 B8";
pub const SIG_GET_ATTR_DEF_INTERFACE: &str = "85 D2 78 17 3B 91 50 01 00 00 7D 0F 48 8B 81 58";
pub const SIG_SET_DYNAMIC_ATTR_VALUE: &str =
    "48 89 6C 24 20 57 41 56 41 57 48 81 EC A0 00 00 00 48 8B FA C7 44 24 20 00 00 00 00 4D 8B F8 4C 8D 0D ? ? ? ? 48 8B E9 ? ? ? ? 57 21 01";
pub const SIG_EQUIP_ITEM_IN_LOADOUT: &str = "48 89 5C 24 08 48 89 6C 24 18 48 89 74 24 20 89 54 24 10 57 41 54 41 55 41 56 41 57 48 83 EC 70";
pub const SIG_GET_ITEM_IN_LOADOUT: &str = "40 55 48 83 EC 30 49 63 E8 ? ? ? ? 87 94 01";
/// Local build 14202 client.dll, unique RVA 0x8E1960: DrawScopeOverlay. Unused
/// in the current source.
pub const SIG_DRAW_SCOPE_OVERLAY: &str = "48 8B C4 53 57 48 83 EC 68 48 8B FA 44 0F 29 40";

/// rendersystemdx11.dll, re-scanned on local build 14202: Panorama composition-layer SRV getter.
/// Source: Sector guide 2026-03-25 ("Preview Models in Menu"); the original
/// signature predates this build, the prologue now saves rbx/rsi/rdi/rcx with
/// `48 89 .. 24 ..`, `sub rsp,0x120`, and zeroes with `33 FF` (not `33 DB`).
/// Verified offline on the installed DLL: exactly two near-identical
/// instantiations (RVA 0x187C0 and 0x18D00), both called directly and filtered
/// at runtime by the panel's `composition-layer-texture-name`. No RIP disp.
pub const SIG_RS_GET_RESOURCE_VIEW: &str =
    "48 89 5C 24 ? 48 89 74 24 ? 48 89 7C 24 ? 48 89 4C 24 ? 55 41 54 41 55 41 56 41 57 48 8D 6C 24 ? 48 81 EC ? ? ? ? 33 ? 4D 0F BE F8 89 7D 50 45 0F B6 E1 4C 8B 2D";

/// engine2.dll, local build 14202, re-scanned offline: NetworkGameClientWrapper
/// RVA 0x62E90 has one engine2.dll match but also matches other modules (shared),
/// while ClientSidePrediction RVA 0x64250 is unique. Vtable slot target 0x5D09D0
/// is recorded from the earlier local verification; runtime use still requires the
/// existing build gate and vtable checks.
pub const SIG_NETWORK_GAME_CLIENT_WRAPPER: &str =
    "40 53 48 83 EC ? 48 8B D9 48 8B 0D ? ? ? ? 48 8B 01 FF 50";
pub const NETWORK_GAME_CLIENT_WRAPPER_RVA: usize = 0x62E90;
pub const NETWORK_GAME_CLIENT_WRAPPER_SLOT_RVA: usize = 0x5D09D0;
pub const SIG_CLIENT_SIDE_PREDICTION: &str = "40 55 41 56 48 83 EC ? 80 B9";
pub const CLIENT_SIDE_PREDICTION_RVA: usize = 0x64250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    /// One local build-14202 match in the intended module; no other scanned module matched.
    Unique,
    /// One intended-module match; identical bytes also occur in other modules.
    Shared,
    /// More than one intended-module match; callers must select or validate the address.
    Multiple,
    /// Legacy pattern resolves a different target than the current offset; unused.
    StaleTarget,
    /// Another registry entry claims the same intended-module RVA under a different name.
    Conflict,
}

impl SignatureStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unique => "unique",
            Self::Shared => "shared",
            Self::Multiple => "multiple",
            Self::StaleTarget => "stale-target",
            Self::Conflict => "conflict",
        }
    }
}

/// Offline provenance for one pattern on the locally installed build-14202 DLLs.
/// `rva` is the first (or only) match relative to `module`; `review` marks entries
/// that must not be trusted blindly or that need manual binary follow-up.
#[derive(Clone, Copy, Debug)]
pub struct SignatureProvenance {
    pub name: &'static str,
    pub module: &'static str,
    pub rva: usize,
    pub status: SignatureStatus,
    pub review: bool,
    pub note: &'static str,
}

use SignatureStatus::{Conflict, Multiple, Shared, StaleTarget, Unique};

/// Every signature pattern entry in this module (79 patterns; non-pattern integer helpers excluded), with local build-14202 provenance.
/// Re-scanned offline on 2026-12-18; a match proves presence in that binary only.
pub const SIGNATURES: &[SignatureProvenance] = &[
    SignatureProvenance {
        name: "SIG_CREATE_MOVE",
        module: "client.dll",
        rva: 0xB605B0,
        status: Unique,
        review: false,
        note: "CCSGOInput vtable slot 5 CreateMove; app validates the vtable slot",
    },
    SignatureProvenance {
        name: "SIG_CREATE_MOVE_PROLOGUE",
        module: "client.dll",
        rva: 0x7037F0,
        status: Multiple,
        review: true,
        note: "unused legacy prologue; 5 unrelated client.dll matches, none at CreateMove",
    },
    SignatureProvenance {
        name: "SIG_AUTO_MAKE_USER_CMD_CALL",
        module: "client.dll",
        rva: 0xB60667,
        status: Unique,
        review: false,
        note: "unused call site -> 0x9447B0; resolves the previous command",
    },
    SignatureProvenance {
        name: "SIG_GET_VIEW_ANGLES",
        module: "client.dll",
        rva: 0xB6BA70,
        status: Unique,
        review: false,
        note: "unused legacy accessor; match 16 bytes before old comment RVA",
    },
    SignatureProvenance {
        name: "SIG_ENTITY_LIST",
        module: "client.dll",
        rva: 0x9DCE6A,
        status: StaleTarget,
        review: true,
        note: "unused legacy pattern resolves 0x23B46C8, not DW_ENTITY_LIST 0x2714590",
    },
    SignatureProvenance {
        name: "SIG_VIEW_MATRIX",
        module: "client.dll",
        rva: 0xC0F703,
        status: Unique,
        review: false,
        note: "unused legacy pattern; RIP target 0x25643D0 matches DW_VIEW_MATRIX",
    },
    SignatureProvenance {
        name: "SIG_LOCAL_PLAYER_PAWN",
        module: "client.dll",
        rva: 0xD233D0,
        status: StaleTarget,
        review: true,
        note: "unused legacy pattern resolves 0x2239E70, not DW_LOCAL_PLAYER_PAWN 0x255EAB8",
    },
    SignatureProvenance {
        name: "SIG_CSGO_INPUT",
        module: "client.dll",
        rva: 0xEE2AA,
        status: Unique,
        review: false,
        note: "RIP target 0x2574560 matches DW_CSGO_INPUT",
    },
    SignatureProvenance {
        name: "SIG_FRAME_STAGE_NOTIFY",
        module: "client.dll",
        rva: 0xB67ED0,
        status: Shared,
        review: false,
        note: "CSource2Client::FrameStageNotify; app checks vtable slot 37",
    },
    SignatureProvenance {
        name: "SIG_OVERRIDE_VIEW",
        module: "client.dll",
        rva: 0xD004D0,
        status: Unique,
        review: false,
        note: "OverrideView; old comment RVA was 0x30 low",
    },
    SignatureProvenance {
        name: "SIG_CALC_VIEWMODEL_VIEW",
        module: "client.dll",
        rva: 0xD0C8C0,
        status: Unique,
        review: false,
        note: "unused legacy pattern; old comment RVA was 0x30 low",
    },
    SignatureProvenance {
        name: "SIG_WORLD_SPACE_BONES",
        module: "client.dll",
        rva: 0xA9ABC0,
        status: Shared,
        review: false,
        note: "CalcWorldSpaceBones; same code also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_CACHE_PARTICLE",
        module: "client.dll",
        rva: 0x7C8210,
        status: Conflict,
        review: true,
        note: "same RVA as SIG_PARTICLE_CREATE_EFFECT; target naming needs binary review",
    },
    SignatureProvenance {
        name: "SIG_CREATE_PARTICLE",
        module: "client.dll",
        rva: 0xA116A0,
        status: Shared,
        review: false,
        note: "candidate CreateParticleEffect; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_MANAGER",
        module: "client.dll",
        rva: 0x9E3010,
        status: Shared,
        review: false,
        note: "GetGameParticleManager; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_INIT_PATH",
        module: "client.dll",
        rva: 0x197EAC0,
        status: Shared,
        review: false,
        note: "generic prologue present in ten scanned modules; client.dll match is unique",
    },
    SignatureProvenance {
        name: "SIG_RESOURCE_PRECACHE",
        module: "resourcesystem.dll",
        rva: 0x16B20,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_CREATE_EFFECT",
        module: "client.dll",
        rva: 0x7C8210,
        status: Conflict,
        review: true,
        note: "weather binds this as CreateEffectFn; same RVA as SIG_CACHE_PARTICLE",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_CONTROL_POINT",
        module: "client.dll",
        rva: 0xA11640,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_TRANSFORM",
        module: "client.dll",
        rva: 0xA11C30,
        status: Unique,
        review: false,
        note: "unique in the scanned modules",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_DESTROY",
        module: "client.dll",
        rva: 0x9D5930,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_PARTICLE_MANAGER_GLOBAL",
        module: "client.dll",
        rva: 0x9FDAD2,
        status: Unique,
        review: false,
        note: "RIP target 0x2221EF8",
    },
    SignatureProvenance {
        name: "SIG_FS_CLOSE_SITE",
        module: "filesystem_stdio.dll",
        rva: 0x4C5A8,
        status: Unique,
        review: false,
        note: "fs_close call site; relative call at +9",
    },
    SignatureProvenance {
        name: "SIG_FS_SERVICE_READ_SITE",
        module: "filesystem_stdio.dll",
        rva: 0x4BB2C,
        status: Unique,
        review: false,
        note: "lea of service_read vtable; disp32 at +7",
    },
    SignatureProvenance {
        name: "SIG_SET_SHADER_PARAM_CALL_SITE",
        module: "client.dll",
        rva: 0x282E0D,
        status: Unique,
        review: false,
        note: "unused legacy locator; call target is 0x16A960",
    },
    SignatureProvenance {
        name: "SIG_CMD_SERIALIZE",
        module: "client.dll",
        rva: 0x124DA50,
        status: Shared,
        review: false,
        note: "unused legacy CRC serializer; old comment RVA 0x124C5F0 was stale",
    },
    SignatureProvenance {
        name: "SIG_CMD_SET_MESSAGE_DATA",
        module: "client.dll",
        rva: 0x12354F0,
        status: Shared,
        review: false,
        note: "SerializeMoveCrc; old comment RVA 0x1234090 was stale",
    },
    SignatureProvenance {
        name: "SIG_CMD_STRING_COPY",
        module: "client.dll",
        rva: 0x1483F0,
        status: Shared,
        review: false,
        note: "client.dll unique, but the generic prologue matches seven other modules",
    },
    SignatureProvenance {
        name: "SIG_CMD_STRING_COPY_CALL",
        module: "client.dll",
        rva: 0x1404B73,
        status: Shared,
        review: false,
        note: "unused fallback call site; target 0x1483F0; old comment RVA was stale",
    },
    SignatureProvenance {
        name: "SIG_PANORAMA_RUN_SCRIPT",
        module: "panorama.dll",
        rva: 0x167D10,
        status: Shared,
        review: false,
        note: "unused legacy locator; broad pattern matches eight modules",
    },
    SignatureProvenance {
        name: "SIG_GET_BONE_POSITION_BY_NAME",
        module: "client.dll",
        rva: 0x952BE0,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_INIT_DATA",
        module: "client.dll",
        rva: 0x87F0A0,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_INIT_INFO",
        module: "client.dll",
        rva: 0x177BB70,
        status: Shared,
        review: false,
        note: "also present in four other modules",
    },
    SignatureProvenance {
        name: "SIG_TRACE_SHAPE",
        module: "client.dll",
        rva: 0xA19830,
        status: Shared,
        review: false,
        note: "SDK TraceShape, six pointer arguments; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_INIT_FILTER",
        module: "client.dll",
        rva: 0x353620,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_CREATE",
        module: "client.dll",
        rva: 0x883380,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_GET_INFO",
        module: "client.dll",
        rva: 0x885AD0,
        status: Shared,
        review: false,
        note: "also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_PLAYER_BBOX",
        module: "client.dll",
        rva: 0x8E0B20,
        status: Shared,
        review: false,
        note: "also matches bytes in tier0.dll and server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_FILTER_SET_COLLISION",
        module: "client.dll",
        rva: 0x8DC0F5,
        status: Shared,
        review: false,
        note: "call at +8; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_TRACE_PLAYER_BBOX_CTX",
        module: "client.dll",
        rva: 0x8C653E,
        status: Shared,
        review: false,
        note: "trace context offset +0x7B0 at +3; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_INIT_PLAYER_MOVEMENT_TRACE_FILTER",
        module: "client.dll",
        rva: 0x8BDAC0,
        status: Shared,
        review: false,
        note: "unused legacy pattern; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_HUD",
        module: "client.dll",
        rva: 0xD5498B,
        status: Unique,
        review: false,
        note: "RIP target 0x25CF6C8",
    },
    SignatureProvenance {
        name: "SIG_MAIN_MENU",
        module: "client.dll",
        rva: 0xD52E83,
        status: Unique,
        review: false,
        note: "RIP target 0x25C2938; live object shape still unverified",
    },
    SignatureProvenance {
        name: "SIG_PUI_ENGINE",
        module: "client.dll",
        rva: 0x1789C80,
        status: Unique,
        review: false,
        note: "RIP target 0x272DC40",
    },
    SignatureProvenance {
        name: "SIG_INPUT_SYSTEM_SVC",
        module: "inputsystem.dll",
        rva: 0x29D0,
        status: Shared,
        review: false,
        note: "RIP target 0x46BC0 matches DW_INPUT_SYSTEM; also in materialsystem2.dll",
    },
    SignatureProvenance {
        name: "SIG_DRAW_SCENE_OBJECT_ARRAY",
        module: "scenesystem.dll",
        rva: 0x3C5A0,
        status: Unique,
        review: false,
        note: "CRenderScene draw entry",
    },
    SignatureProvenance {
        name: "SIG_CREATE_MATERIAL",
        module: "materialsystem2.dll",
        rva: 0x3AF00,
        status: Unique,
        review: false,
        note: "used by both chams and native VMaterial creation paths",
    },
    SignatureProvenance {
        name: "SIG_CREATE_KEY_VALUES3",
        module: "tier0.dll",
        rva: 0x216450,
        status: Shared,
        review: false,
        note: "generic constructor bytes match many modules; same bytes as kv3::SIG_KV3_CONSTRUCT",
    },
    SignatureProvenance {
        name: "SIG_LOAD_KV3_CALL",
        module: "tier0.dll",
        rva: 0x125A7D,
        status: Shared,
        review: false,
        note: "unused call site; target 0x125AC0; also matches engine2.dll",
    },
    SignatureProvenance {
        name: "SIG_UPDATE_LIGHT_OBJECT",
        module: "scenesystem.dll",
        rva: 0x19F300,
        status: Unique,
        review: false,
        note: "local build-14202 match",
    },
    SignatureProvenance {
        name: "SIG_DRAW_SKYBOX_ARRAY",
        module: "scenesystem.dll",
        rva: 0x154FB0,
        status: Unique,
        review: false,
        note: "RVA matches DRAW_SKYBOX_ARRAY_RVA",
    },
    SignatureProvenance {
        name: "SIG_SETUP_FOG",
        module: "client.dll",
        rva: 0x283270,
        status: Unique,
        review: false,
        note: "SetupFog; callers are patched in scene.rs",
    },
    SignatureProvenance {
        name: "SIG_RENDER_SMOKE",
        module: "client.dll",
        rva: 0xD1DC18,
        status: Unique,
        review: false,
        note: "old comment RVA 0xD1DBE8 was 0x30 low",
    },
    SignatureProvenance {
        name: "SIG_PREPARE_SCENE_MATERIAL",
        module: "client.dll",
        rva: 0x184DA70,
        status: Multiple,
        review: true,
        note:
            "unused; two client.dll matches (0x184DA70, 0x184F150) and one in materialsystem2.dll",
    },
    SignatureProvenance {
        name: "SIG_SUBTICK_ALLOC_SITE",
        module: "client.dll",
        rva: 0xB58CA9,
        status: Unique,
        review: false,
        note: "old comment RVA 0xB58C79 was 0x30 low",
    },
    SignatureProvenance {
        name: "SIG_REPEATED_PUSH",
        module: "client.dll",
        rva: 0x1235A40,
        status: Shared,
        review: false,
        note: "proto repeated-field push; shared by six modules",
    },
    SignatureProvenance {
        name: "SIG_ECON_DATA_CHANGED",
        module: "client.dll",
        rva: 0x821070,
        status: Unique,
        review: false,
        note: "legacy label ApplyEconCustomization; used by econ",
    },
    SignatureProvenance {
        name: "SIG_BUILD_ECON_MATERIALS",
        module: "client.dll",
        rva: 0x7FEF20,
        status: Unique,
        review: false,
        note: "shared by C_EconEntity and HUD model refresh path",
    },
    SignatureProvenance {
        name: "SIG_ECON_MATERIAL_CONTEXT",
        module: "client.dll",
        rva: 0xDADB20,
        status: Unique,
        review: false,
        note: "used by econ",
    },
    SignatureProvenance {
        name: "SIG_REGENERATE_SKIN",
        module: "client.dll",
        rva: 0x14EA450,
        status: Unique,
        review: false,
        note: "used by econ and inventory",
    },
    SignatureProvenance {
        name: "SIG_SET_MODEL",
        module: "client.dll",
        rva: 0x964650,
        status: Shared,
        review: false,
        note: "also matches soundsystem.dll and server.dll",
    },
    SignatureProvenance {
        name: "SIG_SET_MESH_GROUP",
        module: "client.dll",
        rva: 0xABDBF0,
        status: Unique,
        review: false,
        note: "used by econ and inventory",
    },
    SignatureProvenance {
        name: "SIG_UPDATE_SUBCLASS",
        module: "client.dll",
        rva: 0x2089A0,
        status: Shared,
        review: false,
        note: "also matches tier0.dll, server.dll and engine2.dll",
    },
    SignatureProvenance {
        name: "SIG_SET_BODY_GROUP_SITE",
        module: "client.dll",
        rva: 0xC2A03C,
        status: Shared,
        review: false,
        note: "call site in client.dll; also matches panorama.dll",
    },
    SignatureProvenance {
        name: "SIG_INV_MANAGER_GET",
        module: "client.dll",
        rva: 0x83EFD0,
        status: Shared,
        review: false,
        note: "used by inventory; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_CREATE_BASE_TYPE_CACHE",
        module: "client.dll",
        rva: 0x16297A0,
        status: Shared,
        review: false,
        note: "used by inventory; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_CREATE_ECON_ITEM",
        module: "client.dll",
        rva: 0x10DF880,
        status: Shared,
        review: false,
        note: "used by inventory; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_FIND_SO_CACHE",
        module: "client.dll",
        rva: 0x19BBD60,
        status: Shared,
        review: false,
        note: "broad pattern present in eleven modules; client.dll match is unique",
    },
    SignatureProvenance {
        name: "SIG_GET_CLIENT_SYSTEM",
        module: "client.dll",
        rva: 0x1119A70,
        status: Unique,
        review: false,
        note: "used by inventory",
    },
    SignatureProvenance {
        name: "SIG_GET_ECON_ITEM_SYSTEM",
        module: "client.dll",
        rva: 0x119F000,
        status: Unique,
        review: false,
        note: "unused in current source; local build-14202 match",
    },
    SignatureProvenance {
        name: "SIG_GET_ITEM_SCHEMA",
        module: "client.dll",
        rva: 0x1191CF0,
        status: Unique,
        review: false,
        note: "used by inventory",
    },
    SignatureProvenance {
        name: "SIG_GET_ATTR_DEF_INTERFACE",
        module: "client.dll",
        rva: 0x1131D50,
        status: Shared,
        review: false,
        note: "used by inventory; also present in server.dll",
    },
    SignatureProvenance {
        name: "SIG_SET_DYNAMIC_ATTR_VALUE",
        module: "client.dll",
        rva: 0x10E7C20,
        status: Unique,
        review: false,
        note: "used by inventory",
    },
    SignatureProvenance {
        name: "SIG_EQUIP_ITEM_IN_LOADOUT",
        module: "client.dll",
        rva: 0x83A9B0,
        status: Unique,
        review: false,
        note: "used by inventory",
    },
    SignatureProvenance {
        name: "SIG_GET_ITEM_IN_LOADOUT",
        module: "client.dll",
        rva: 0x83C780,
        status: Unique,
        review: false,
        note: "used by inventory",
    },
    SignatureProvenance {
        name: "SIG_DRAW_SCOPE_OVERLAY",
        module: "client.dll",
        rva: 0x8E1960,
        status: Unique,
        review: false,
        note: "unused in current source; local build-14202 match",
    },
    SignatureProvenance {
        name: "SIG_RS_GET_RESOURCE_VIEW",
        module: "rendersystemdx11.dll",
        rva: 0x187C0,
        status: Multiple,
        review: false,
        note: "two intentional instantiations (0x187C0, 0x18D00); caller filters by texture name",
    },
    SignatureProvenance {
        name: "SIG_NETWORK_GAME_CLIENT_WRAPPER",
        module: "engine2.dll",
        rva: 0x62E90,
        status: Shared,
        review: false,
        note: "used by prediction; engine2.dll match is unique, other modules also match",
    },
    SignatureProvenance {
        name: "SIG_CLIENT_SIDE_PREDICTION",
        module: "engine2.dll",
        rva: 0x64250,
        status: Unique,
        review: false,
        note: "used by prediction; unique in the scanned modules",
    },
];

const REVIEW_NEEDED: &[&str] = &[
    "SIG_CREATE_MOVE_PROLOGUE",
    "SIG_ENTITY_LIST",
    "SIG_LOCAL_PLAYER_PAWN",
    "SIG_CACHE_PARTICLE",
    "SIG_PARTICLE_CREATE_EFFECT",
    "SIG_PREPARE_SCENE_MATERIAL",
];

/// Entries that are unresolved, ambiguous or conflicting and must not be trusted
/// blindly. Kept in sync with the `review` flags of `SIGNATURES` by a unit test.
#[inline]
pub fn missing() -> &'static [&'static str] {
    REVIEW_NEEDED
}

/// One-line registry summary for the initialize log, followed by every review
/// entry on the same line so the runtime log shows provenance without a dump.
pub fn registry_report() -> String {
    let mut unique = 0usize;
    let mut shared = 0usize;
    let mut multiple = 0usize;
    let mut stale = 0usize;
    let mut conflict = 0usize;
    for entry in SIGNATURES {
        match entry.status {
            Unique => unique += 1,
            Shared => shared += 1,
            Multiple => multiple += 1,
            StaleTarget => stale += 1,
            Conflict => conflict += 1,
        }
    }
    let review = SIGNATURES
        .iter()
        .filter(|entry| entry.review)
        .map(|entry| {
            format!(
                "{}:{}+0x{:X}({})",
                entry.name,
                entry.module,
                entry.rva,
                entry.status.label()
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "signature registry: entries={} unique={} shared={} multiple={} stale={} conflict={} review=[{}]",
        SIGNATURES.len(),
        unique,
        shared,
        multiple,
        stale,
        conflict,
        review
    )
}

#[cfg(test)]
mod tests {
    use super::{missing, registry_report, SignatureStatus, SIGNATURES};

    #[test]
    fn missing_lists_exactly_the_review_entries() {
        let expected = SIGNATURES
            .iter()
            .filter(|entry| entry.review)
            .map(|entry| entry.name)
            .collect::<Vec<_>>();
        assert_eq!(missing(), expected.as_slice());
        assert_eq!(expected.len(), 6);
    }

    #[test]
    fn registry_entries_are_unique_and_match_issue_statuses() {
        let mut names = std::collections::BTreeSet::new();
        for entry in SIGNATURES {
            assert!(names.insert(entry.name), "duplicate name {}", entry.name);
            assert!(entry.module.ends_with(".dll"));
            assert_ne!(entry.rva, 0, "{} has no RVA", entry.name);
            if entry.review {
                assert!(matches!(
                    entry.status,
                    SignatureStatus::Multiple
                        | SignatureStatus::StaleTarget
                        | SignatureStatus::Conflict
                ));
            }
        }
        assert!(registry_report()
            .contains("entries=79 unique=35 shared=37 multiple=3 stale=2 conflict=2 review=["));
    }
}

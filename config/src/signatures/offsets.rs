// Config block: global RVAs and schema from include/ (cs2-sdk, build 14202, 2026-12-18).
// Единственный не-schema офсет — MODEL_STATE_BONE_ARRAY (IDA, client.dll).

/// Адрес client.dll получаем через GetModuleHandleA в рантайме.
pub const CLIENT_BASE: usize = 0; // module base, не константа дампа

pub const DW_ENTITY_LIST: usize = 0x2714590;
pub const DW_GAME_ENTITY_SYSTEM: usize = 0x2714590;
/// CGameEntitySystem highest index from build 14202 offsets/offsets.json.
/// Entity walks still scan allocated chunks rather than relying on this counter.
pub const DW_HIGHEST_ENTITY_INDEX: usize = 0x2120;
/// Массив указателей чанков внутри CGameEntitySystem.
pub const ENTITY_LIST_OFFSET: usize = 0x10;
pub const DW_LOCAL_PLAYER_PAWN: usize = 0x255EAB8;
pub const DW_LOCAL_PLAYER_CONTROLLER: usize = 0x2536300;
pub const DW_VIEW_MATRIX: usize = 0x25643D0;
pub const DW_VIEW_ANGLES: usize = 0x2574BE8;
pub const DW_CSGO_INPUT: usize = 0x2574560;
// i_csgo_input: in_thirdperson 0x229, movement fields 0x258..0x26C, view_angles 0x2D0
// (Source 2 layout).
pub const CSGO_INPUT_IN_THIRDPERSON: usize = 0x229;
/// ConCommand_thirdperson RVA 0xB5E930: pitch/yaw/distance at +0x230..0x238.
pub const CSGO_INPUT_CAMERA_OFFSET: usize = 0x230;
pub const CSGO_INPUT_FORWARD_MOVE: usize = 0x258;
pub const CSGO_INPUT_LEFT_MOVE: usize = 0x25C;
pub const CSGO_INPUT_MOUSE_DELTA_X: usize = 0x264;
pub const CSGO_INPUT_VIEW_ANGLES: usize = 0x2D0;
/// SDK persistent mouse view; independent of the active command buffer.
pub const CSGO_INPUT_LIVE_VIEW_ANGLES: usize = 0x688;
// CViewSetup (Source 2 layout): world/viewmodel fov, origin, angles,
// explicit-aspect flag.
pub const VIEW_SETUP_WORLD_FOV: usize = 0x498;
pub const VIEW_SETUP_VIEWMODEL_FOV: usize = 0x49C;
pub const VIEW_SETUP_ORIGIN: usize = 0x4A0;
pub const VIEW_SETUP_VIEW_ANGLE: usize = 0x4B8;
pub const VIEW_SETUP_ASPECT_RATIO: usize = 0x4D4;
pub const VIEW_SETUP_FLAGS: usize = 0x551;
/// CViewSetup::m_view_flags explicit-aspect bit (Source 2 layout).
pub const VIEW_FLAG_EXPLICIT_ASPECT: u8 = 1 << 1;
pub const DW_GLOBAL_VARS: usize = 0x222AAD0;
/// `pGameTraceManager` (cs2-sdk build 14201, `offsets/offsets.hpp`).
pub const DW_GAME_TRACE_MANAGER: usize = 0x2221B10;
pub const DW_PREDICTION: usize = 0x255E9C0;
pub const DW_GLOW_MANAGER: usize = 0x255B110;
pub const DW_INPUT_SYSTEM: usize = 0x46BC0; // inputsystem.dll

// C_Inferno (local schema dump 2026-11-24): fire hull, read-only overlay.
pub const INFERNO_FIRE_POSITIONS: usize = 0x1108; // VectorWS[64], stride 0xC
pub const INFERNO_FIRE_COUNT: usize = 0x1A48; // int32
pub const INFERNO_LIFETIME: usize = 0x1A50; // float32
pub const INFERNO_MAX_FIRES: usize = 64;
// CEntityIdentity::m_designerName — CUtlSymbolLarge (const char*).
pub const ENTITY_DESIGNER_NAME: usize = 0x20;

pub const INPUT_RELATIVE_MOUSE_FLAG_OFFSET: usize = 84;
pub const INPUT_SET_RELATIVE_MOUSE_VFUNC: usize = 76;

// C_BaseEntity: m_iHealth 0x34C, m_iTeamNum 0x3E7, m_pGameSceneNode 0x330, m_pCollision 0x340.
pub const PAWN_HEALTH: usize = 0x34C;
pub const PAWN_LIFE_STATE: usize = 0x354;
/// C_BaseEntity schema, include/schemas/client_dll.hpp, build 14201 (03.12.2026).
pub const PAWN_SIMULATION_TICK: usize = 0x390;
pub const PAWN_SIMULATION_TIME: usize = 0x3B8;
pub const PAWN_TEAM: usize = 0x3E7;
pub const PAWN_FLAGS: usize = 0x3F4;
pub const PAWN_VELOCITY: usize = 0x430;
/// C_BaseEntity::m_vecAbsVelocity (м/с в мировых координатах) — нужен movement.
pub const PAWN_ABS_VELOCITY: usize = 0x3F8;
/// C_BaseEntity::m_MoveType (MOVETYPE_*).
pub const PAWN_MOVE_TYPE: usize = 0x525;
/// C_BaseEntity::m_nActualMoveType (MOVETYPE_*, build 14201).
pub const PAWN_ACTUAL_MOVE_TYPE: usize = 0x526;
pub const PAWN_COLLISION: usize = 0x340;
// CCollisionProperty::m_vecMins / m_vecMaxs (Vector) в мировых координатах после + origin.
pub const COLLISION_MINS: usize = 0x40;
pub const COLLISION_MAXS: usize = 0x4C;
// C_BaseModelEntity::m_vecViewOffset (CNetworkViewOffsetVector, xyz + w).
pub const PAWN_VIEW_OFFSET: usize = 0xF60;
// C_CSPlayerPawn::m_ArmorValue.
pub const PAWN_ARMOR: usize = 0x1F00;
// C_CSPlayerPawn::m_entitySpottedState 0x1EB8 + EntitySpottedState_t::m_bSpotted 0x8.
pub const PAWN_SPOTTED: usize = 0x1EC0;
/// EntitySpottedState_t::m_bSpottedByMask (uint32[2]) at +0xC.
pub const PAWN_SPOTTED_BY_MASK: usize = 0x1EC4;
// C_CSPlayerPawn::m_bIsScoped / m_iShotsFired.
pub const PAWN_SCOPED: usize = 0x1ED0;
pub const PAWN_SHOTS_FIRED: usize = 0x1EE8;
// Относительно CGameSceneNode (не pawn): CGameSceneNode::m_vecAbsOrigin 0xC8.
pub const PAWN_ABS_ORIGIN: usize = 0xC8;
pub const PAWN_SCENE_NODE: usize = 0x330;
// C_BasePlayerPawn::m_pWeaponServices / CPlayer_WeaponServices::m_hActiveWeapon.
pub const PAWN_WEAPON_SERVICES: usize = 0x12F0;
pub const PAWN_MOVEMENT_SERVICES: usize = 0x1330;
pub const MOVEMENT_LAST_IMPULSES: usize = 0x1CC;
pub const PAWN_OBSERVER_SERVICES: usize = 0x1308;
pub const OBSERVER_TARGET: usize = 0x4C;
pub const WEAPON_SERVICE_ACTIVE: usize = 0x60;
// CPlayer_WeaponServices::m_hMyWeapons (C_NetworkUtlVectorBase<CHandle>).
pub const WEAPON_SERVICES_WEAPONS: usize = 0x48;
/// C_NetworkUtlVectorBase: `u32 m_size` at +0, element pointer at +8.
pub const NET_VECTOR_SIZE: usize = 0x00;
pub const NET_VECTOR_DATA: usize = 0x08;
/// Handle array cap used when scanning a player's weapon list for C4.
pub const MAX_OWNED_WEAPONS: usize = 64;
/// C_EconItemView::m_iItemDefinitionIndex для C4.
pub const WEAPON_C4_DEF_INDEX: i16 = 49;
// C_BasePlayerPawn::m_pItemServices → CCSPlayer_ItemServices.
pub const PAWN_ITEM_SERVICES: usize = 0x12F8;
pub const ITEM_SERVICES_DEFUSER: usize = 0x48;
pub const ITEM_SERVICES_HELMET: usize = 0x49;
// CCSPlayerController::m_pInGameMoneyServices → m_iAccount.
pub const CONTROLLER_MONEY_SERVICES: usize = 0x818;
pub const MONEY_ACCOUNT: usize = 0x40;
// C_BasePlayerWeapon::m_iClip1 and C_EconEntity::m_AttributeManager::m_Item::m_iItemDefinitionIndex.
pub const WEAPON_CLIP1: usize = 0x1928;
pub const WEAPON_DEF_INDEX: usize = 0x1290 + 0x50 + 0x1BA;
// Econ schema descriptors read offline from wb_ida/newclient/client.dll, 26.11.2026.
pub const ECON_ITEM: usize = 0x1290 + 0x50;
pub const ECON_ATTRIBUTES_INITIALIZED: usize = 0x1288;
pub const ECON_OWNER_XUID: usize = 0x18A0;
pub const ECON_FALLBACK_PAINT: usize = 0x18A8;
pub const ECON_FALLBACK_SEED: usize = 0x18AC;
pub const ECON_FALLBACK_WEAR: usize = 0x18B0;
pub const ECON_FALLBACK_STATTRAK: usize = 0x18B4;
pub const ITEM_RESTORE_MATERIAL: usize = 0x1B8;
pub const ITEM_DEFINITION: usize = 0x1BA;
pub const ITEM_QUALITY: usize = 0x1BC;
pub const ITEM_ID_HIGH: usize = 0x1D0;
pub const ITEM_ID_LOW: usize = 0x1D4;
pub const ITEM_INITIALIZED: usize = 0x1E8;
pub const ITEM_ATTRIBUTE_VECTOR: usize = 0x208 + 0x08;
pub const ITEM_CUSTOM_NAME: usize = 0x2F8;
pub const ITEM_INITIALIZED_TAGS: usize = 0x5A8;
pub const PAWN_ECON_GLOVES: usize = 0x17A0;
pub const PAWN_REAPPLY_GLOVES: usize = 0x179D;
pub const PAWN_HUD_ARMS: usize = 0x1DD8;
pub const ENTITY_IDENTITY: usize = 0x10;
pub const IDENTITY_HANDLE: usize = 0x10;
pub const IDENTITY_FLAGS: usize = 0x30;
pub const ENTITY_OWNER_HANDLE: usize = 0x520;
pub const ENTITY_SUBCLASS: usize = 0x380;
pub const SCENE_CHILD: usize = 0x40;
pub const SCENE_SIBLING: usize = 0x48;
pub const SCENE_OWNER: usize = 0x30;
pub const MODEL_STATE_NAME: usize = 0xA8;
pub const MODEL_STATE_MESH_MASK: usize = 0x208;
// C_BaseEntity::m_nSubclassID + 0x8 points at weapon vdata.
pub const WEAPON_VDATA: usize = 0x380 + 0x8;
// CCSWeaponBaseVData::m_iMaxClip1 (the weapon name string lives at +0x720).
pub const VDATA_MAX_CLIP1: usize = 0x4D0;
/// CCSWeaponBaseVData::m_szName — `const char*` ("weapon_ak47").
pub const VDATA_WEAPON_NAME: usize = 0x720;
// CSkeletonInstance::m_modelState 0x140; CModelState::m_pBoneArray 0x80 (IDA).
pub const SCENE_NODE_MODEL_STATE: usize = 0x140;
pub const MODEL_STATE_BONE_ARRAY: usize = 0x80;
// CCSPlayerController::m_sSanitizedPlayerName 0x878 (CUtlString: ptr, len).
pub const CONTROLLER_PLAYER_NAME: usize = 0x878;
pub const CONTROLLER_PING: usize = 0x838;
// Build 14201 (`include/schemas/client_dll.hpp:6849-6850`): CCSPlayerController pawn handles.
pub const CONTROLLER_PLAYER_PAWN: usize = 0x92C;
pub const CONTROLLER_OBSERVER_PAWN: usize = 0x930;
// C_BasePlayerPawn::m_hController (CHandle<CBasePlayerController>), cs2-dumper 2026-11-24.
pub const PAWN_CONTROLLER_HANDLE: usize = 0x14BC;
pub const ENGINE_BUILD_NUMBER: usize = 0x6B2D18;
pub const NETCHANNEL_CLIENT: usize = 0x9AFB70;

/// Engine build for the supplied 2026-12-18 offset/schema dump.
/// Individual native function signatures retain their own validation guards.
/// Other builds remain unsupported and cannot read snapshots.
pub const EXPECTED_BUILD_NUMBER: u32 = 14202;

/// True when `actual` is the build these offsets were dumped for.
#[inline]
pub const fn build_matches(actual: u32) -> bool {
    actual == EXPECTED_BUILD_NUMBER
}

// ---- CUserCmd (client.dll) ----
// Build 14202 layout: CCSGOInput slot 5 CreateMove is at client.dll RVA
// 0xB605B0 and is validated against the vtable by app startup. Individual
// CUserCmd/CBaseUserCmdPB fields below are schema-derived and still await
// controlled runtime layout validation.
/// CUserCmd::csgoUserCmd.pBaseCmd.
pub const CMD_BASE_CMD: usize = 0x40;
pub const CMD_COMMAND_NUMBER: usize = 0x08;
/// CUserCmd::m_nCommandType (client.dll). CS2 reads it as
/// `cmp dword ptr [cmd+0x94], 2` at CreateMove RVA 0xB606B1 and only advances the
/// command sequence on the non-overwrite path; Command system:
/// mirrors the same `== 2` test.
pub const CMD_COMMAND_TYPE: usize = 0x94;
/// CUserCmd::nButtons (CInButtonState) — vtable в +0x0.
pub const CMD_BUTTONS: usize = 0x58;
/// CInButtonState::nValue.
pub const CMD_BUTTON_VALUE: usize = 0x08;
/// CUserCmd::csgoUserCmd.inputHistoryField.nCurrentSize.
pub const CMD_HISTORY_COUNT: usize = 0x30;
/// CUserCmd::csgoUserCmd.inputHistoryField.pRep (Rep_t: int + T*[]).
pub const CMD_HISTORY_REP: usize = 0x38;
/// CUserCmd::csgoUserCmd.nHasBits.
pub const CMD_HAS_BITS: usize = 0x20;
/// include/engine/cusercmd.h, build 14201. -1 means no indexed primary attack.
pub const CMD_ATTACK1_HISTORY: usize = 0x4C;
pub const CMD_ATTACK2_HISTORY: usize = 0x50;
pub const CMD_MESSAGE: usize = 0x10;

/// CBaseUserCmdPB::nHasBits.
// include/engine/cbaseusercmdpb.h, build 14201: message-relative offsets.
pub const BASE_HAS_BITS: usize = 0x10;
pub const BASE_MOVE_CRC: usize = 0x30;
pub const PB_ARENA_METADATA: usize = 0x08;
pub const BASE_SUBTICK_FIELD: usize = 0x18;
pub const REPEATED_COUNT: usize = 0x08;
pub const REPEATED_REP: usize = 0x10;
pub const REPEATED_ELEMENTS: usize = 0x08;
pub const SUBTICK_BUTTON: usize = 0x18;
pub const SUBTICK_PRESSED: usize = 0x20;
pub const SUBTICK_WHEN: usize = 0x24;
/// include/engine/csubtickmovestep.h, build 14201.
pub const SUBTICK_ANALOG_FORWARD: usize = 0x28;
pub const SUBTICK_ANALOG_LEFT: usize = 0x2C;
pub const SUBTICK_YAW_DELTA: usize = 0x34;
pub const SUBTICK_PITCH_DELTA: usize = 0x30;
pub const SUBTICK_MESSAGE_SIZE: usize = 0x38;
/// CBaseUserCmdPB::pInButtonState.
pub const BASE_BUTTON_STATE: usize = 0x38;
/// CBaseUserCmdPB::pViewAngles (CMsgQAngle: CBasePB 0x18 + QAngle).
pub const BASE_VIEW_ANGLES: usize = 0x40;
pub const BASE_FORWARD_MOVE: usize = 0x58;
pub const BASE_SIDE_MOVE: usize = 0x5C;
pub const BASE_UP_MOVE: usize = 0x60;
pub const BASE_CLIENT_TICK: usize = 0x54;
pub const BASE_RANDOM_SEED: usize = 0x6C;
pub const BASE_MOUSE_DX: usize = 0x70;
pub const BASE_MOUSE_DY: usize = 0x74;

/// CBasePB::nHasBits (для CInButtonStatePB и CMsgQAngle).
pub const PB_HAS_BITS: usize = 0x10;
/// Protobuf cached serialized byte size (u32), not a second has-bits mask.
pub const PB_CACHED_BITS: usize = 0x14;
/// CInButtonStatePB::nValue.
pub const PB_BUTTON_VALUE: usize = 0x18;
/// CMsgQAngle::angValue (QAngle).
pub const PB_ANGLE_VALUE: usize = 0x18;
/// CCSGOInputHistoryEntryPB::pViewAngles.
pub const HISTORY_VIEW_ANGLES: usize = 0x18;

const DW_OFFSETS: [(&str, usize, &str); 12] = [
    ("DW_ENTITY_LIST", DW_ENTITY_LIST, "client.dll"),
    ("DW_GAME_ENTITY_SYSTEM", DW_GAME_ENTITY_SYSTEM, "client.dll"),
    (
        "DW_HIGHEST_ENTITY_INDEX",
        DW_HIGHEST_ENTITY_INDEX,
        "client.dll",
    ),
    ("DW_LOCAL_PLAYER_PAWN", DW_LOCAL_PLAYER_PAWN, "client.dll"),
    (
        "DW_LOCAL_PLAYER_CONTROLLER",
        DW_LOCAL_PLAYER_CONTROLLER,
        "client.dll",
    ),
    ("DW_VIEW_MATRIX", DW_VIEW_MATRIX, "client.dll"),
    ("DW_VIEW_ANGLES", DW_VIEW_ANGLES, "client.dll"),
    ("DW_CSGO_INPUT", DW_CSGO_INPUT, "client.dll"),
    ("DW_GLOBAL_VARS", DW_GLOBAL_VARS, "client.dll"),
    ("DW_PREDICTION", DW_PREDICTION, "client.dll"),
    ("DW_GLOW_MANAGER", DW_GLOW_MANAGER, "client.dll"),
    ("DW_INPUT_SYSTEM", DW_INPUT_SYSTEM, "inputsystem.dll"),
];

/// Local build-14202 provenance for the offsets guarded by the build check.
/// `value` duplicates the live constant so tests can detect drift; matching a
/// local binary target does not make the runtime layout or behavior verified.
#[derive(Clone, Copy, Debug)]
pub struct OffsetProvenance {
    pub name: &'static str,
    pub module: &'static str,
    pub value: usize,
    pub source: &'static str,
    pub local_binary_verified: bool,
    pub review: bool,
    pub note: &'static str,
}

const OFFSET_PROVENANCE: &[OffsetProvenance] = &[
    OffsetProvenance {
        name: "DW_ENTITY_LIST",
        module: "client.dll",
        value: DW_ENTITY_LIST,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: true,
        note: "legacy SIG_ENTITY_LIST resolves 0x23B46C8, not this global; read the offset directly",
    },
    OffsetProvenance {
        name: "DW_GAME_ENTITY_SYSTEM",
        module: "client.dll",
        value: DW_GAME_ENTITY_SYSTEM,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "alias of DW_ENTITY_LIST",
    },
    OffsetProvenance {
        name: "DW_HIGHEST_ENTITY_INDEX",
        module: "client.dll",
        value: DW_HIGHEST_ENTITY_INDEX,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not used for entity walks; chunks are scanned instead",
    },
    OffsetProvenance {
        name: "DW_LOCAL_PLAYER_PAWN",
        module: "client.dll",
        value: DW_LOCAL_PLAYER_PAWN,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: true,
        note: "legacy SIG_LOCAL_PLAYER_PAWN resolves 0x2239E70, not this global; read the offset directly",
    },
    OffsetProvenance {
        name: "DW_LOCAL_PLAYER_CONTROLLER",
        module: "client.dll",
        value: DW_LOCAL_PLAYER_CONTROLLER,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not re-verified by the offline signature scan",
    },
    OffsetProvenance {
        name: "DW_VIEW_MATRIX",
        module: "client.dll",
        value: DW_VIEW_MATRIX,
        source: "local binary + build-14202 offsets dump",
        local_binary_verified: true,
        review: false,
        note: "SIG_VIEW_MATRIX RIP target matches this global",
    },
    OffsetProvenance {
        name: "DW_VIEW_ANGLES",
        module: "client.dll",
        value: DW_VIEW_ANGLES,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not re-verified by the offline signature scan",
    },
    OffsetProvenance {
        name: "DW_CSGO_INPUT",
        module: "client.dll",
        value: DW_CSGO_INPUT,
        source: "local binary + build-14202 offsets dump",
        local_binary_verified: true,
        review: false,
        note: "SIG_CSGO_INPUT RIP target matches; app also validates CSGOInput vtable slot 5",
    },
    OffsetProvenance {
        name: "DW_GLOBAL_VARS",
        module: "client.dll",
        value: DW_GLOBAL_VARS,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not re-verified by the offline signature scan",
    },
    OffsetProvenance {
        name: "DW_PREDICTION",
        module: "client.dll",
        value: DW_PREDICTION,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not re-verified by the offline signature scan",
    },
    OffsetProvenance {
        name: "DW_GLOW_MANAGER",
        module: "client.dll",
        value: DW_GLOW_MANAGER,
        source: "2026-12-18 build-14202 offsets dump",
        local_binary_verified: false,
        review: false,
        note: "not re-verified by the offline signature scan",
    },
    OffsetProvenance {
        name: "DW_INPUT_SYSTEM",
        module: "inputsystem.dll",
        value: DW_INPUT_SYSTEM,
        source: "local binary + build-14202 offsets dump",
        local_binary_verified: true,
        review: false,
        note: "SIG_INPUT_SYSTEM_SVC RIP target matches",
    },
    OffsetProvenance {
        name: "ENGINE_BUILD_NUMBER",
        module: "engine2.dll",
        value: ENGINE_BUILD_NUMBER,
        source: "build-14202 offsets dump",
        local_binary_verified: false,
        review: true,
        note: "on-disk read at +0x6B2D18 is 0xFFFFFFFF, not a runtime build value",
    },
];

/// One-line provenance summary for the initialize log. Only issues are listed
/// by name; the full source/u/v table remains in `OFFSET_PROVENANCE`.
pub fn provenance_report() -> String {
    let local = OFFSET_PROVENANCE
        .iter()
        .filter(|entry| entry.local_binary_verified)
        .count();
    let review = OFFSET_PROVENANCE
        .iter()
        .filter(|entry| entry.review)
        .map(|entry| format!("{}:{}+0x{:X}", entry.name, entry.module, entry.value))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "offset provenance: entries={} local_binary={} review=[{}]",
        OFFSET_PROVENANCE.len(),
        local,
        review
    )
}

#[inline]
pub fn is_resolved() -> bool {
    DW_OFFSETS.iter().all(|&(_, value, _)| value != 0)
}

pub fn describe_missing() -> Vec<&'static str> {
    DW_OFFSETS
        .iter()
        .filter(|&&(_, value, _)| value == 0)
        .map(|&(name, _, _module)| {
            if name == "DW_INPUT_SYSTEM" {
                "DW_INPUT_SYSTEM: inputsystem.dll + dwInputSystem"
            } else {
                "offset: cs2-dumper output/offsets.rs → client.dll"
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        build_matches, is_resolved, provenance_report, DW_OFFSETS, EXPECTED_BUILD_NUMBER,
        OFFSET_PROVENANCE,
    };

    #[test]
    fn build_guard_accepts_only_the_dumped_build() {
        assert!(build_matches(EXPECTED_BUILD_NUMBER));
        assert!(!build_matches(EXPECTED_BUILD_NUMBER + 1));
        assert!(!build_matches(EXPECTED_BUILD_NUMBER - 1));
        assert!(!build_matches(0));
    }

    #[test]
    fn dw_offsets_are_resolved() {
        assert!(is_resolved());
    }

    #[test]
    fn provenance_covers_every_dw_offset_with_matching_values() {
        for &(name, value, module) in &DW_OFFSETS {
            let entry = OFFSET_PROVENANCE
                .iter()
                .find(|entry| entry.name == name)
                .unwrap_or_else(|| panic!("missing provenance for {name}"));
            assert_eq!(entry.value, value, "{name} value drift");
            assert_eq!(entry.module, module, "{name} module drift");
        }
        assert!(provenance_report().contains(
            "offset provenance: entries=13 local_binary=3 review=[DW_ENTITY_LIST:client.dll+0x2714590,DW_LOCAL_PLAYER_PAWN:client.dll+0x255EAB8,ENGINE_BUILD_NUMBER:engine2.dll+0x6B2D18]"
        ));
    }
}

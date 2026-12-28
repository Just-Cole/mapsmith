//! Jenkins one-at-a-time hash, which the game uses in place of most names.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Hash the bytes as given. Metadata struct and field names are case sensitive.
pub const fn joaat(s: &str) -> u32 {
    joaat_bytes(s.as_bytes())
}

pub const fn joaat_bytes(b: &[u8]) -> u32 {
    let mut h = 0u32;
    let mut i = 0;
    while i < b.len() {
        h = h.wrapping_add(b[i] as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Hash an asset name (model, texture, file). These are always lower case.
pub fn name_hash(s: &str) -> u32 {
    joaat(&s.to_ascii_lowercase())
}

/// Names of the metadata structs and fields we want shown as text.
const META_NAMES: &str = "CMapData CMapTypes CEntityDef CMloInstanceDef CBaseArchetypeDef \
CTimeArchetypeDef CMloArchetypeDef CMloRoomDef CMloPortalDef CMloEntitySet CMloTimeCycleModifier \
CTimeCycleModifier CCarGen CLODLight CDistantLODLight CBlockDesc CCompositeEntityType \
CExtensionDefLightEffect CExtensionDefParticleEffect CExtensionDefAudioEmitter CExtensionDefAudioCollisionSettings \
CExtensionDefLadder CExtensionDefDoor CExtensionDefSpawnPoint CExtensionDefSpawnPointOverride \
CExtensionDefBuoyancy CExtensionDefExplosionEffect CExtensionDefExpression CExtensionDefLightShaft \
CExtensionDefProcObject CExtensionDefWindDisturbance CLightAttrDef FloatXYZ VECTOR3 \
name parent flags contentFlags streamingExtentsMin streamingExtentsMax entitiesExtentsMin entitiesExtentsMax \
entities containerLods boxOccluders occludeModels physicsDictionaries instancedData timeCycleModifiers \
carGenerators LODLightsSOA DistantLODLightsSOA block ImapLink PropInstanceList GrassInstanceList \
version exportedBy owner time archetypeName guid position rotation scaleXY scaleZ parentIndex lodDist \
childLodDist lodLevel numChildren priorityLevel extensions ambientOcclusionMultiplier \
artificialAmbientOcclusion tintValue groupId floorId defaultEntitySets numExitPortals MLOInstflags \
archetypes dependencies compositeEntityTypes specialAttribute bbMin bbMax bsCentre bsRadius hdTextureDist \
textureDictionary clipDictionary drawableDictionary physicsDictionary assetType assetName timeFlags \
mloFlags rooms portals entitySets blend timecycleName secondaryTimecycleName portalCount \
exteriorVisibiltyDepth attachedObjects roomFrom roomTo mirrorPriority opacity audioOcclusion corners \
locations minExtents maxExtents percentage range startHour endHour orientX orientY perpendicularLength \
carModel bodyColorRemap1 bodyColorRemap2 bodyColorRemap3 bodyColorRemap4 popGroup livery direction falloff \
falloffExponent hash coneInnerAngle coneOuterAngleOrCapExt coronaIntensity RGBI numStreetLights category \
timeAndStateFlags rage__fwInstancedMapData instances offsetPosition offsetRotation effectHash fxName fxType boneTag scale probability color \
LODTYPES_DEPTH_HD LODTYPES_DEPTH_LOD LODTYPES_DEPTH_SLOD1 LODTYPES_DEPTH_SLOD2 LODTYPES_DEPTH_SLOD3 \
LODTYPES_DEPTH_SLOD4 LODTYPES_DEPTH_ORPHANHD PRI_REQUIRED PRI_OPTIONAL_HIGH PRI_OPTIONAL_MEDIUM \
PRI_OPTIONAL_LOW ASSET_TYPE_UNINITIALIZED ASSET_TYPE_FRAGMENT ASSET_TYPE_DRAWABLE \
ASSET_TYPE_DRAWABLEDICTIONARY ASSET_TYPE_ASSETLESS";

/// Look up the text for a metadata name hash.
pub fn meta_name(h: u32) -> Option<&'static str> {
    static T: OnceLock<HashMap<u32, &'static str>> = OnceLock::new();
    T.get_or_init(|| META_NAMES.split_whitespace().map(|n| (joaat(n), n)).collect())
        .get(&h)
        .copied()
}

/// Shader names worth telling apart when drawing.
const SHADERS: &str = "default spec normal normal_spec normal_spec_detail normal_spec_dpm normal_spec_pxm normal_pxm \
normal_reflect normal_spec_reflect emissive emissivenight emissivestrong emissive_speclum emissive_additive_alpha \
normal_spec_emissive reflect spec_reflect cutout cutout_fence cutout_fence_normal cutout_spec_tnt cutout_tnt \
decal decal_normal_only decal_dirt decal_glue decal_spec_only decal_tnt decal_emissive_only normal_decal \
normal_spec_decal normal_spec_reflect_decal normal_spec_decal_detail normal_spec_decal_pxm spec_decal \
spec_reflect_decal reflect_decal alpha spec_alpha normal_alpha normal_spec_alpha emissive_alpha \
normal_reflect_alpha normal_spec_reflect_alpha reflect_alpha glass glass_env glass_normal_spec_reflect \
glass_reflect glass_pv glass_pv_env glass_spec glass_emissive glass_emissivenight mirror_default mirror_decal \
trees trees_normal trees_normal_spec trees_lod trees_shadow_proxy cable terrain_cb_4lyr terrain_cb_4lyr_2tex \
terrain_cb_w_4lyr terrain_cb_w_4lyr_2tex terrain_cb_w_4lyr_spec parallax parallax_specmap ptfx_model spec_tnt \
normal_tnt normal_spec_tnt default_tnt default_noedge default_detail normal_detail gta_default gta_spec \
gta_normal gta_normal_spec water_river water_riverlod water_riverocean water_rivershallow water_shallow water_fountain water_terrainfoam water_riverfoam water_foam water_poolenv water_decal weapon_normal_spec_tnt";

pub fn shader_name(h: u32) -> String {
    static T: OnceLock<HashMap<u32, &'static str>> = OnceLock::new();
    T.get_or_init(|| SHADERS.split_whitespace().map(|n| (joaat(n), n)).collect())
        .get(&h)
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("hash_{h:08X}"))
}

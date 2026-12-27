//! OS- and architecture-matched WebGL GPU catalog and builders.

use serde_json::json;

use crate::stealth::generator::dataset::GpuSpec;
use crate::stealth::gpu::{self, GpuProfile, WebGL1Surface};

/// Look up a [`GpuSpec`] by ID, or fall back to an OS/arch-appropriate default GPU.
pub fn gpu_spec(id: &str) -> Option<GpuSpec> {
    match id {
        // === Windows D3D11 GPUs ===
        "win_nvidia_rtx_3060" => Some(GpuSpec {
            id: "win_nvidia_rtx_3060",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_rtx_4070" => Some(GpuSpec {
            id: "win_nvidia_rtx_4070",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 (0x00002786) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_rtx_3080" => Some(GpuSpec {
            id: "win_nvidia_rtx_3080",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3080 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_gtx_1660s" => Some(GpuSpec {
            id: "win_nvidia_gtx_1660s",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_amd_rx_6700_xt" => Some(GpuSpec {
            id: "win_amd_rx_6700_xt",
            family: "amd",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_amd_rx_7800_xt" => Some(GpuSpec {
            id: "win_amd_rx_7800_xt",
            family: "amd",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 7800 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_intel_iris_xe" => Some(GpuSpec {
            id: "win_intel_iris_xe",
            family: "intel",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x000046A6) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_intel_uhd_770" => Some(GpuSpec {
            id: "win_intel_uhd_770",
            family: "intel",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Intel(R) UHD Graphics 770 (0x00004680) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),

        // === macOS Apple Silicon (arm64) GPUs ===
        "mac_apple_m1" => Some(GpuSpec {
            id: "mac_apple_m1",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M1"),
        }),
        "mac_apple_m2" => Some(GpuSpec {
            id: "mac_apple_m2",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M2"),
        }),
        "mac_apple_m2_pro" => Some(GpuSpec {
            id: "mac_apple_m2_pro",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M2 Pro"),
        }),
        "mac_apple_m3" => Some(GpuSpec {
            id: "mac_apple_m3",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_macos(),
        }),
        "mac_apple_m3_pro" => Some(GpuSpec {
            id: "mac_apple_m3_pro",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_pro_macos(),
        }),
        "mac_apple_m3_max" => Some(GpuSpec {
            id: "mac_apple_m3_max",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_max_macos(),
        }),

        // === macOS Intel (x86_64) GPUs ===
        "mac_amd_radeon_pro_5500m" => Some(GpuSpec {
            id: "mac_amd_radeon_pro_5500m",
            family: "amd",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, ANGLE Metal Renderer: AMD Radeon Pro 5500M, Unspecified Version)",
            ),
        }),
        "mac_amd_radeon_pro_5300m" => Some(GpuSpec {
            id: "mac_amd_radeon_pro_5300m",
            family: "amd",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, ANGLE Metal Renderer: AMD Radeon Pro 5300M, Unspecified Version)",
            ),
        }),
        "mac_intel_iris_plus_655" => Some(GpuSpec {
            id: "mac_intel_iris_plus_655",
            family: "intel",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, ANGLE Metal Renderer: Intel(R) Iris(TM) Plus Graphics 655, Unspecified Version)",
            ),
        }),

        // === Linux Mesa / OpenGL GPUs ===
        "linux_intel_uhd_630" => Some(GpuSpec {
            id: "linux_intel_uhd_630",
            family: "intel",
            os_family: "linux",
            cpu_arch: "x86",
            profile: gpu::intel_uhd_630_linux(),
        }),
        "linux_intel_iris_xe" => Some(GpuSpec {
            id: "linux_intel_iris_xe",
            family: "intel",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Mesa Intel(R) Xe Graphics (TGL GT2), OpenGL 4.6)",
            ),
        }),
        "linux_amd_radeon_rx_6600" => Some(GpuSpec {
            id: "linux_amd_radeon_rx_6600",
            family: "amd",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 6600 (radeonsi, navi23, LLVM 18.1.3, DRM 3.57), OpenGL 4.6)",
            ),
        }),
        "linux_nvidia_rtx_3060" => Some(GpuSpec {
            id: "linux_nvidia_rtx_3060",
            family: "nvidia",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060/PCIe/SSE2, OpenGL 4.6.0)",
            ),
        }),

        // === Android Mobile GPUs ===
        "android_adreno_750" => Some(GpuSpec {
            id: "android_adreno_750",
            family: "adreno",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Qualcomm)",
                "ANGLE (Qualcomm, Adreno (TM) 750, OpenGL ES 3.2)",
            ),
        }),
        "android_adreno_740" => Some(GpuSpec {
            id: "android_adreno_740",
            family: "adreno",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Qualcomm)",
                "ANGLE (Qualcomm, Adreno (TM) 740, OpenGL ES 3.2)",
            ),
        }),
        "android_mali_g715_mp7" => Some(GpuSpec {
            id: "android_mali_g715_mp7",
            family: "mali",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Google)",
                "ANGLE (Google, Mali-G715 MP7, OpenGL ES 3.2)",
            ),
        }),
        "android_mali_g715_immortalis" => Some(GpuSpec {
            id: "android_mali_g715_immortalis",
            family: "mali",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (ARM)",
                "ANGLE (ARM, Mali-G715, OpenGL ES 3.2)",
            ),
        }),

        // === iOS Mobile Safari Apple GPU ===
        "ios_apple_gpu" => Some(GpuSpec {
            id: "ios_apple_gpu",
            family: "apple",
            os_family: "ios",
            cpu_arch: "arm",
            profile: ios_apple_gpu(),
        }),

        _ => None,
    }
}

/// Default GPU spec for a given `(os_family, cpu_arch)` pair.
pub fn default_gpu_for(os_family: &str, cpu_arch: &str) -> GpuSpec {
    let id = match (os_family, cpu_arch) {
        ("macos", "x86") => "mac_amd_radeon_pro_5500m",
        ("macos", _) => "mac_apple_m3",
        ("linux", _) => "linux_intel_uhd_630",
        ("android", _) => "android_mali_g715_mp7",
        ("ios", _) => "ios_apple_gpu",
        _ => "win_nvidia_rtx_3060",
    };
    gpu_spec(id).expect("default GPU ID must exist")
}

/// Build a Windows ANGLE D3D11 `GpuProfile` reusing the verified Chrome D3D11
/// extensions, params, and shader precision from `gpu::nvidia_rtx_3060_windows()`.
fn windows_d3d11_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::nvidia_rtx_3060_windows();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base
}

/// Build an Apple Silicon Metal `GpuProfile` matching the verified M3 WebGL 2 + WebGL 1 surfaces.
fn apple_metal_gpu(chip_name: &str) -> GpuProfile {
    let mut base = gpu::apple_m3_macos();
    base.unmasked_renderer =
        format!("ANGLE (Apple, ANGLE Metal Renderer: {chip_name}, Unspecified Version)");
    base
}

/// Build an Intel Mac Metal `GpuProfile` (no ASTC/PVRTC since Intel Macs lack Apple Silicon TBDR).
fn macos_intel_metal_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::apple_m3_macos();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base.extensions.retain(|e| {
        e != "WEBGL_compressed_texture_astc"
            && e != "WEBGL_compressed_texture_etc"
            && e != "WEBGL_compressed_texture_etc1"
            && e != "WEBGL_compressed_texture_pvrtc"
    });
    if let Some(ref mut w1) = base.webgl1 {
        w1.extensions.retain(|e| {
            e != "WEBGL_compressed_texture_astc"
                && e != "WEBGL_compressed_texture_etc"
                && e != "WEBGL_compressed_texture_etc1"
                && e != "WEBGL_compressed_texture_pvrtc"
        });
    }
    base
}

/// Build a Linux Mesa / OpenGL 4.6 `GpuProfile`.
fn linux_opengl_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::intel_uhd_630_linux();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base
}

/// Build an Android Chrome mobile WebGL 2 + WebGL 1 `GpuProfile` (OpenGL ES 3.2,
/// mobile compressed texture formats ASTC/ETC, no desktop S3TC/BPTC).
fn android_mobile_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let base = gpu::apple_m3_macos();
    let webgl2_exts = vec![
        "EXT_color_buffer_float".into(),
        "EXT_color_buffer_half_float".into(),
        "EXT_disjoint_timer_query_webgl2".into(),
        "EXT_float_blend".into(),
        "EXT_texture_filter_anisotropic".into(),
        "KHR_parallel_shader_compile".into(),
        "OES_texture_float_linear".into(),
        "WEBGL_compressed_texture_astc".into(),
        "WEBGL_compressed_texture_etc".into(),
        "WEBGL_compressed_texture_etc1".into(),
        "WEBGL_debug_renderer_info".into(),
        "WEBGL_debug_shaders".into(),
        "WEBGL_lose_context".into(),
        "WEBGL_multi_draw".into(),
    ];
    let webgl1 = WebGL1Surface {
        version: "WebGL 1.0 (OpenGL ES 2.0 Chromium)".into(),
        shading_language_version: "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".into(),
        extensions: vec![
            "ANGLE_instanced_arrays".into(),
            "EXT_blend_minmax".into(),
            "EXT_color_buffer_half_float".into(),
            "EXT_float_blend".into(),
            "EXT_frag_depth".into(),
            "EXT_sRGB".into(),
            "EXT_shader_texture_lod".into(),
            "EXT_texture_filter_anisotropic".into(),
            "KHR_parallel_shader_compile".into(),
            "OES_element_index_uint".into(),
            "OES_fbo_render_mipmap".into(),
            "OES_standard_derivatives".into(),
            "OES_texture_float".into(),
            "OES_texture_float_linear".into(),
            "OES_texture_half_float".into(),
            "OES_texture_half_float_linear".into(),
            "OES_vertex_array_object".into(),
            "WEBGL_color_buffer_float".into(),
            "WEBGL_compressed_texture_astc".into(),
            "WEBGL_compressed_texture_etc".into(),
            "WEBGL_compressed_texture_etc1".into(),
            "WEBGL_debug_renderer_info".into(),
            "WEBGL_debug_shaders".into(),
            "WEBGL_depth_texture".into(),
            "WEBGL_draw_buffers".into(),
            "WEBGL_lose_context".into(),
        ],
    };
    let mut params = base.params;
    for (pname, val) in &mut params {
        if *pname == 0x0D33 || *pname == 0x851C || *pname == 0x84E8 {
            *val = json!(8192);
        }
    }
    GpuProfile {
        vendor: "WebKit".into(),
        renderer: "WebKit WebGL".into(),
        version: "WebGL 2.0 (OpenGL ES 3.0 Chromium)".into(),
        shading_language_version: "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".into(),
        unmasked_vendor: unmasked_vendor.to_string(),
        unmasked_renderer: unmasked_renderer.to_string(),
        extensions: webgl2_exts,
        params,
        shader_precision: base.shader_precision,
        webgl1: Some(webgl1),
    }
}

/// Build an iOS Mobile Safari 18 `GpuProfile` (`Apple Inc.` / `Apple GPU`,
/// Safari WebGL 2 + WebGL 1 surfaces without desktop Chromium suffixes).
fn ios_apple_gpu() -> GpuProfile {
    let base = gpu::apple_m3_macos();
    let webgl2_exts = vec![
        "EXT_color_buffer_float".into(),
        "EXT_color_buffer_half_float".into(),
        "EXT_float_blend".into(),
        "EXT_texture_filter_anisotropic".into(),
        "KHR_parallel_shader_compile".into(),
        "OES_texture_float_linear".into(),
        "WEBGL_compressed_texture_astc".into(),
        "WEBGL_compressed_texture_etc".into(),
        "WEBGL_compressed_texture_etc1".into(),
        "WEBGL_compressed_texture_pvrtc".into(),
        "WEBGL_debug_renderer_info".into(),
        "WEBGL_lose_context".into(),
        "WEBGL_multi_draw".into(),
    ];
    let webgl1 = WebGL1Surface {
        version: "WebGL 1.0".into(),
        shading_language_version: "WebGL GLSL ES 1.0 (1.0)".into(),
        extensions: vec![
            "ANGLE_instanced_arrays".into(),
            "EXT_blend_minmax".into(),
            "EXT_color_buffer_half_float".into(),
            "EXT_frag_depth".into(),
            "EXT_sRGB".into(),
            "EXT_shader_texture_lod".into(),
            "EXT_texture_filter_anisotropic".into(),
            "OES_element_index_uint".into(),
            "OES_standard_derivatives".into(),
            "OES_texture_float".into(),
            "OES_texture_float_linear".into(),
            "OES_texture_half_float".into(),
            "OES_texture_half_float_linear".into(),
            "OES_vertex_array_object".into(),
            "WEBGL_compressed_texture_astc".into(),
            "WEBGL_compressed_texture_etc".into(),
            "WEBGL_compressed_texture_etc1".into(),
            "WEBGL_compressed_texture_pvrtc".into(),
            "WEBGL_debug_renderer_info".into(),
            "WEBGL_depth_texture".into(),
            "WEBGL_draw_buffers".into(),
            "WEBGL_lose_context".into(),
        ],
    };
    GpuProfile {
        vendor: "WebKit".into(),
        renderer: "WebKit WebGL".into(),
        version: "WebGL 2.0".into(),
        shading_language_version: "WebGL GLSL ES 3.00".into(),
        unmasked_vendor: "Apple Inc.".into(),
        unmasked_renderer: "Apple GPU".into(),
        extensions: webgl2_exts,
        params: base.params,
        shader_precision: base.shader_precision,
        webgl1: Some(webgl1),
    }
}

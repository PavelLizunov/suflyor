//! Pinned CrispASR v0.8.58 archives and their extracted file manifests.
//! Retain the upstream license and third-party notices with each engine.
use super::{Asset, Package};

pub(super) const PACKAGES: &[Package] = &[
    Package {
        os: "linux",
        arch: "x86_64",
        folder: "crispasr-linux-x86_64",
        archive: Asset {
            name: "crispasr-linux-x86_64.tar.gz",
            bytes: 45_837_612,
            sha256: "aae26dc8092ebd81e37665baef6ddd8f8b405d3f5223d8a6c35b19fcebe59baf",
        },
        files: &[
            Asset {
                name: "LICENSE",
                bytes: 1_184,
                sha256: "aa918fb53ff1948e12cdae8136e045210fb6db222a1f6f0c14bad48e6de2100e",
            },
            Asset {
                name: "THIRD_PARTY_NOTICES.txt",
                bytes: 53_350,
                sha256: "57ce6c4c433489e76ed9e85b425a1f085a2e3d126d628dc60f9e4d4303b18ae0",
            },
            Asset {
                name: "crispasr",
                bytes: 33_899_152,
                sha256: "0f6cfebaff2a3674d81baa5d0fd925f3d97eb5ce3392efa876601b8d05087795",
            },
            Asset {
                name: "crispasr-quantize",
                bytes: 30_208_872,
                sha256: "7a53d4ffb3202530f92220e771de31826e798d7950070c0fa684d0de4c2f393d",
            },
            Asset {
                name: "libc2pa_c.so",
                bytes: 22_118_968,
                sha256: "903a9d66ac448ef488e3129a5e41807fe849c9d0384623c8881bb7223b683ba8",
            },
            Asset {
                name: "libgfortran.so.5",
                bytes: 3_041_224,
                sha256: "1f88b664f788e688d0999b6ef01a0e92afdf2bcfe9955ff0d34447ce86b54624",
            },
            Asset {
                name: "libgomp.so.1",
                bytes: 317_376,
                sha256: "4427bcbbc6faac6eaa4e8906ea4668e1615c9cfdff442549a8f5b49c3639217f",
            },
            Asset {
                name: "libopenblas.so.0",
                bytes: 38_433_296,
                sha256: "a8bd40c188fa20362bc1d5728a21370211c5203ddb7d689ebffe8aae0c57eb0a",
            },
            Asset {
                name: "libquadmath.so.0",
                bytes: 293_488,
                sha256: "aae16e635cf513d7cb1a809b26d7b544a05b44558da271ccc4def7240a295bd4",
            },
        ],
    },
    Package {
        os: "macos",
        arch: "aarch64",
        folder: "crispasr-macos-arm64",
        archive: Asset {
            name: "crispasr-macos-arm64.tar.gz",
            bytes: 19_351_862,
            sha256: "9808020c023e9f4de48295c36424a4e26e354e247de555ab888cf40ceafac7a1",
        },
        files: &[
            Asset {
                name: "LICENSE",
                bytes: 1_184,
                sha256: "aa918fb53ff1948e12cdae8136e045210fb6db222a1f6f0c14bad48e6de2100e",
            },
            Asset {
                name: "THIRD_PARTY_NOTICES.txt",
                bytes: 53_350,
                sha256: "57ce6c4c433489e76ed9e85b425a1f085a2e3d126d628dc60f9e4d4303b18ae0",
            },
            Asset {
                name: "crispasr",
                bytes: 29_920_632,
                sha256: "5224c67bd7a2e920f13e266dca38d6309e13aeaf6218f77eef37197d719c2802",
            },
            Asset {
                name: "crispasr-quantize",
                bytes: 950_256,
                sha256: "7a60d9e2efd003cb5a1748137b3cdc3919355da8a0252f7aaa62de3243fbfdd3",
            },
            Asset {
                name: "libc2pa_c.dylib",
                bytes: 18_762_880,
                sha256: "4e8fb55c1db2cf13ac5445dcd3e406112a8e920232a49378a63b53da07237d17",
            },
        ],
    },
    Package {
        os: "windows",
        arch: "x86_64",
        folder: "crispasr-windows-x86_64-cpu",
        archive: Asset {
            name: "crispasr-windows-x86_64-cpu.zip",
            bytes: 9_989_655,
            sha256: "f106a1a8a776df11e1515008fde40eb0543f277872068ae2bd97657ebbf92de9",
        },
        files: &[
            Asset {
                name: "LICENSE",
                bytes: 1_206,
                sha256: "51b246c135c42131ec3bee3ed9a70284b2559f0516d76c9f617dcddb9e682869",
            },
            Asset {
                name: "THIRD_PARTY_NOTICES.txt",
                bytes: 54_234,
                sha256: "7ad088611f61730ea5bcd495db8ed74f3fb77d68653238f3197b480f04b20010",
            },
            Asset {
                name: "crispasr-quantize.exe",
                bytes: 636_928,
                sha256: "de03d135fd5679cb9ef4e12103d8ed4fb99df39e5e6561d3840deedf781a833e",
            },
            Asset {
                name: "crispasr.exe",
                bytes: 21_137_408,
                sha256: "3f5da72c48082bf8a320fea2e4dc7a8634a7c50295a955a3344a618022dc7666",
            },
            Asset {
                name: "openblas.dll",
                bytes: 1_778_688,
                sha256: "4a9b62c7d23134d6307eb1e6a70849a6dff8a42172a5e5c23c1a1515b2e69a42",
            },
        ],
    },
];

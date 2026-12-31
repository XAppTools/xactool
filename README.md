# xactool

xactool is the Rust compiler for Apple asset catalogs in XAppStudio. Run `pwsh -File ./setup-assets.ps1` from the XAppStudio root. Build with stable Rust and a C compiler for the bundled LZFSE encoder and zlib. On Windows, install the MSVC C++ build tools. See [third-party notices](THIRD-PARTY.txt). The executable runs independently. The `.swift.in` files are text templates for generated source files.

## Usage

```powershell
cargo run --locked -p xactool -- --platform iphoneos --minimum-deployment-target 16.0 --target-device iphone --target-device ipad --compile out --app-icon AppIcon --output-partial-info-plist out/Assets.plist Assets.xcassets
cargo run --locked -p xactool -- --platform iphoneos --minimum-deployment-target 16.0 --bundle-identifier org.example.app --generate-objc-asset-symbols out/GeneratedAssetSymbols.h --generate-swift-asset-symbols out/GeneratedAssetSymbols.swift --generate-asset-symbol-index out/Index.plist Assets.xcassets
cargo run --locked -p xactool -- --platform macosx --minimum-deployment-target 14.0 --target-device mac --compile out --app-icon AppIcon --output-partial-info-plist out/Assets.plist Assets.xcassets
```

Use `--help` to list the available options. You can specify multiple catalogs for the same product. When you generate symbols only, the compiler reads metadata without decoding images. It can produce reports as plain text, XML, or binary plists. The version reported by `--version` identifies the emulated interface.

## Library integration

Use `xactool::XCAssetCompiler::new("17.0").compile(path)` in Rust. This selects the only app icon set if one exists. Use `compile_catalogs(paths, icon)` to select an icon by name or omit it with `None`. Read the bundle files and the partial XML plist from `CompileResult`. Set `rasterizer` to fill the supplied premultiplied RGBA buffer for SVG image sets. Use `execute` for CLI operations. Each diagnostic can include the path of the affected asset. Text reports identify the catalog and relative path on one line.

For macOS, set `XCAssetCompiler::target_devices` to `vec!["mac".into()]` before compilation. In Swift, use `XCAssetCompiler(deploymentTarget: "14.0", targetDevices: [.mac])`. The in-process and command-line compilers use the same platform selection.

The optional [Swift package](swift/Package.swift) uses the same Rust compiler in process. Build the dynamic library first. Add the package to your Swift project and link the library from the Cargo output directory. Keep that library available at runtime. The CLI has no Swift runtime dependency.

```powershell
cargo rustc --locked --offline --release -p xactool --lib --features swift --crate-type cdylib
$out = (Resolve-Path target/release).Path
$env:Path = "$out;$env:Path"
swift test -j 1 --disable-index-store --package-path swift --scratch-path "$env:TEMP/xactool-swift" -Xlinker "-libpath:$out"
```

```swift
import Foundation
import XActool

func compileAssets(_ catalog: URL) async throws -> Data {
    let compiler = XCAssetCompiler(deploymentTarget: "17.0")
    let result = try await compiler.compile(catalog: catalog)
    return result.carData
}
```

Swift exposes `CompileResult.carData`, `infoPlist`, `looseFiles` and `warnings`. Pass a synchronous `SVGRasterizer` that returns premultiplied BGRA bytes to customize rendering. Use `ACTool(arguments:).run(workingDirectory:)` to write files. Pass trusted output paths. The working directory resolves relative arguments without changing the process directory.

## Swift AssetKit compatibility

Use `--swift-compatibility` to reproduce three behaviors of the Swift compiler.

| Invocation | Default | With `--swift-compatibility` |
| --- | --- | --- |
| `--compile` with a symbol output | Write both outputs | Generate only symbols |
| `--app-icon` without `--output-partial-info-plist` | Compile the icon | Ignore the primary icon request and issue a notice |
| Texture, cube texture, mipmap or AR group in a catalog | Compile supported Metal textures and ARKit groups. Reject unsupported sets | Skip the set and issue a compilation warning |

Use the default mode to detect unsupported resources before shipping. Check the warnings if you enable compatibility. Tag queries still read asset metadata in both modes.

Both iOS modes ignore unknown device families. A command without an action returns an empty report. A tag query without inputs returns an empty list. Specify the minimum deployment target to generate Swift compatibility types for iOS versions before 17 or macOS versions before 14. Without a target, the compiler uses modern Swift symbols and records iOS 15.0 or macOS 12.0 in the CAR.

Read diagnostics from standard output in the requested format. An argument error or a failed write returns status 1. A symbols-only command attempts each file and lists successful writes. With `--export-dependency-info`, a failed catalog compilation still records its inputs.

Use `--enable-incremental-distill YES` to cache compiled PNG and TIFF image records and GPU-compressed JPEG records. The compiler creates `.xactool-cache` beside the output directory. Use a trusted build directory. Cache entries depend on the input bytes, filename, image settings and executable. Repeated builds also compare the final output bytes before writing. It also checks the dependency file, generated symbols and pack manifests. A `SOURCE_DATE_EPOCH` setting still sets the requested pack timestamps.

`--generate-asset-symbol-errors` accepts `YES` (default) or `NO`. `--lightweight-asset-runtime-mode` accepts `default`, `enabled` or `disabled`. It also accepts `YES` and `NO` for compatibility. Symbol error generation is unverified. Its switch only validates the value. The runtime defaults to the bundled Rust implementation. During compilation, `disabled` or `NO` emits a notice because the Apple system runtime is unavailable.

The compiler targets iOS devices, iOS simulators and macOS. It also accepts four options without applying them. These are `--ui-framework-family`, `--complication`, `--leaderboard-identifier-prefix` and `--leaderboard-set-identifier-prefix`.

Use `--flattened-app-icon-path Icon.png` with `--app-icon` to export the base icon. Use `--skip-app-store-deployment` to omit the distribution warning for a missing App Store icon. Device builds with `--compress-pngs` write CgBI icon PNGs.

## Asset selection

Repeat `--include-language it` for each language. The compiler keeps unlocalized entries and matches locale names without regard to case. Use `--include-partial-info-plist-localizations NO` to omit `CFBundleLocalizations` from the partial plist. For sticker labels, add `--sticker-pack-strings-file Pack:it:Labels.strings`. This writes `Pack.stickerpack/it.lproj/Pack.strings`.

Use `--filter-for-device-model iPhone15,2` to select the iPhone 14 Pro simulator profile. The 184 [profiles](src/device.rs) cover 165 distinct iPhone and iPad identifiers, including configurations with `-A` or `-B` suffixes. Each profile specifies a scale, display gamut, performance memory class and graphics capability. The compiler checks the complete configuration before the base model. The compiler selects a variant per appearance, direction, locale and size class. It keeps unscaled sources separate. For generated app icons, SVG and PDF bitmaps, it uses the profile scale. For Metal textures it keeps ASTC on Apple GPU family 2 and later or RGBA8 on family 1. It rejects Metal textures on known devices without Metal. A nonempty `--filter-for-thinning-device-configuration` takes precedence. Use `--filter-for-device-os-version 16.0` to exclude launch images that require a later OS.

When both `--target-device iphone` and `--target-device ipad` are explicit, the compiler groups compatible images and icons in shared sheets. It also groups glyphs and uses CAR sprite links. Use `--optimization time` to keep separate image records. Incremental builds cache decoded pixels before packing. Sheet links use bottom-left coordinates and include the source geometry.

## macOS catalogs and icons

Use `--platform macosx` and specify the macOS deployment target. The target device is `mac`. The compiler selects Mac slots ahead of matching universal slots, including 1x and 2x resolution variants, and writes these slots without device qualifiers. It records the macOS deployment platform in the CAR. It uses independently addressable image records and AppKit appearance names. It reuses image, color, symbol and data encoders. Custom symbols retain their vector glyphs without the iOS point-size cache. Named AppKit colors use the offline `osx` color table. Generated Swift asset symbols use the macOS 14 availability boundary for backwards deployment support. The desktop asset symbol index lists custom symbol sets in its `symbols` array.

Supply a macOS `.appiconset` in the catalog or a standalone `.iconset` directory. Specify `--app-icon` with the base name to select the application icon. Each populated slot must have a square PNG with the declared dimensions. The compiler encodes 16- and 32-point 1x representations as straight-alpha ARGB planes with ICNS run-length compression. It preserves alpha and embedded color profiles in the PNG-based Retina and larger representations. The small ARGB representations use decoded sRGB pixels. It writes the supplied 16, 32, 128, 256 and 512 point 1x and 2x representations. A 1024 × 1024 master PNG in an `.appiconset` fills missing representations using premultiplied resizing. A named `.appiconset` also produces CAR icon images and a multisize descriptor. For example, compile a standalone icon set as follows.

```powershell
cargo run --locked -p xactool -- --platform macosx --minimum-deployment-target 14.0 --compile out --app-icon AppIcon --output-partial-info-plist out/Assets.plist AppIcon.iconset
```

The partial plist sets `CFBundleIconFile` for the ICNS and `CFBundleIconName` for a named CAR icon. Named catalog and Composer icons use the icon base name for both entries, as Apple actool does. Copy the icon and the other resources into `Contents/Resources` in the application bundle. The [Apple iconset format](https://developer.apple.com/library/archive/documentation/Xcode/Reference/xcode_ref-Asset_Catalog_Format/IconSetType.html) specifies the input names and resolutions. ICNS representation identifiers follow the [published icon format table](https://docs.rs/icns/latest/src/icns/icontype.rs.html). The small icon encoding follows Apple-generated `ic04` and `ic05` records and the [ICNS ARGB format](https://fileformats.org/image/icon/icns/). Desktop CAR key order, key semantics, icon parts, multisize descriptors and indices follow the [Apple-generated Chromium catalog](https://chromium.googlesource.com/chromium/src/+/76310d7f3bddcc2ea142853109a29bc16a31e07c/chrome/app/theme/chromium/mac/Assets.car). Appearance names and identifiers follow the [Apple-generated OpenUsage Icon Composer catalog](https://github.com/robinebers/openusage/blob/main/assets/AppIcon.prebuilt/Assets.car) and [observed CoreUI records](https://blog.timac.org/2018/1018-reverse-engineering-the-car-file-format/).

The inspected reference Git blobs are `302ae118d0e559b8e36e043b76e32dc7f93c6a8a` (classic Chromium icon, macOS 12.0) and `41de7cf614137cd966d25bbadef4d3d74ee0de2f` (layered OpenUsage icon, macOS 15.0). Both use storage version 17 and key semantics 1. The classic catalog has part 220 for icon images and part 218 for multisize descriptors. The layered catalog adds appearance-specific parts 245 and 246 for stacks and groups. The compiler tests assert these structural fields. No external reference catalogs are required for normal tests.

The desktop `.icon` compiler accepts `supported-platforms.squares` set to `shared` or a list containing `macOS`. It writes the named Icon Composer layer stack, light, dark and tinted appearance records, seven fallback CAR icon sizes and the normal ICNS representations. Unless a dark fill specialization is supplied, the dark background uses the native two-stop system gradient. Tinted uses the default artwork and fill unless specialized. It reuses the graphics renderer described below. The desktop fallback previews use an inset rounded icon body with a soft shadow. The corner geometry follows an inspected Apple-generated desktop preview. Glass and shadow effects in the fallback preview are approximations. Native Xcode 26 and 27 assetutil comparisons confirm group translucency, blur, shadow, lighting and specular metadata. Xcode 27 also confirms the refraction and specular-location fields; exact desktop shader rendering remains unverified. Use `--standalone-icon-behavior none` to omit the ICNS when compiling a named `.appiconset` or `.icon`. For macOS, `--flattened-app-icon-path` is accepted with a primary icon and the compiler emits the normal CAR and ICNS resources without a flattened PNG, matching actool. The compiler rejects unknown desktop system color names. iOS launch images, sticker packs and on-demand packs do not compile for macOS.

Desktop Metal 2D and cube texture sets accept the mipmap containers and explicit pixel formats described below. Automatic format selection writes a single RGBA8 track for data or RGBA8 sRGB for colors. Mac slots supersede universal slots. Desktop compilation omits mobile graphics and memory requirements. The default origin is `top-left`. Generated desktop levels use a clamped five-lobe Lanczos filter directly from the nearest supplied level. Color textures use linear-light filtering and linear RGB premultiplication when requested. The output pixel format selects its transfer function and byte quantization. For sRGB color textures, CoreUI transfers the stored alpha as well as color channels. Data textures retain the raw channels. Native reference comparisons match the captured impulse, one-dimensional and floating-point data mipmaps byte-for-byte; the captured odd-dimension fixture differs by at most three byte values per channel and captured color fixtures by at most one. A standalone `.mipmapset` outside a texture set produces no rendition. An empty desktop catalog produces no CAR.

Desktop sprite atlases write linked images and packed sprite pages into `Assets.car` with either optimization setting. They accept Mac and universal sprites at 1x and 2x. Set `provides-namespace` in the `.spriteatlas` properties to qualify sprite names. The compiler preserves appearance-specific groups, including the identifiers used by internal sheet links. Desktop texture and sprite atlas metadata tests follow actual Xcode 26.6 actool and assetutil reference captures. Native macOS validation confirms AppKit named images, localized assets, data assets, custom symbols, light and dark colors, and global high-contrast color selection. It also confirms icon representations, Metal 2D and cube texture lookup and SpriteKit atlas loading. Generated mipmap samples can differ from Apple output. Whole-file byte equality and exact symbol and layered icon rendering remain unverified.

## Supported iOS assets

- **Image variants.** Use size classes, locale, memory and Metal feature selectors. PNG and TIFF support RGB and gray ICC input profiles, sRGB and Display P3 output, alignment insets and three-part or nine-part resizing.
- **Metal textures.** Supply one `.mipmapset` per variant in a `.textureset`. For a `.cubetextureset`, supply six square mipmap sets per variant. Set `cube-face` to `x+`, `x-`, `y+`, `y-`, `z+` and `z-`. Use the same dimensions and level count on all faces. Select variants with `idiom`, `memory` and `graphics-feature-set`. Use a PNG, JPEG or HEIF base level. Add explicit levels or generate them with `level-mode` set to `all`. Use `fixed` to stop at the last supplied level or `none` for the base only. Automatic selection writes RGBA8 and ASTC 4×4 variants. Set `pixel-format` on the texture slot to select R8, RG8, RGBA8, RGBA8 sRGB, R16F, RG16F, RGBA16F, BGR10 XR sRGB or ASTC 4×4 or 8×8 in linear or sRGB format. Use the [Apple slot names](https://developer.apple.com/library/archive/documentation/Xcode/Reference/xcode_ref-Asset_Catalog_Format/2DTextureType.html). All six faces must agree. Choose `colors`, `non-premultiplied-colors` or `data` for interpretation.
- **ARKit groups.** List universal `.arreferenceimage` and `.arobject` entries under `resources` in an `.arresourcegroup`. Set the physical `width` of each reference image. Use meters (default), centimeters, inches, feet or yards for `unit`. Supply a PNG, TIFF, JPEG or HEIF image. Use an Xcode object directory or an ARKit version 1 ZIP archive. Both require a tracking map and an origin. The compiler copies the tracking data. It does not scan objects or assess tracking quality.

- **Image sets.** Use PNG, TIFF, JPEG, HEIC, HEIF, AVCI, SVG, or single-page PDF files. Set `template-rendering-intent` to `template`, `original` or `default`. Embed images directly in SVG documents. The compiler preserves HEIF and AVCI data. Shared builds can normalize JPEG metadata while retaining the compressed scan. AVCI support does not include transcoding. For PDF and SVG, each explicit bitmap takes priority at its scale. The compiler fills missing scales from a matching vector, then the 1x vector, then the highest available scale. An explicit 1x vector takes priority over an unscaled vector. PDF dimensions depend on the declared scale. SVG dimensions use the document size. Set `properties.preserves-vector-representation` to true to store each selected vector source at its declared scale. Otherwise the highest-scale vector remains in the image section at scale zero. Each bitmap can contain up to 67,108,864 pixels, including row padding.
- **Color sets.** Specify color components or a system color reference. The compiler supports luminosity, contrast, gamut, scale, iPhone and iPad variants, and namespaced groups.
- **GPU compression.** Set `compression-type` on a PNG, TIFF or JPEG image entry. `gpu-optimized-best` uses ASTC 4×4. `gpu-optimized-smallest` uses ASTC 8×8. Both are lossy. Use these settings only for ASTC-capable targets. Without a known model, the compiler honors the requested compression without checking hardware support.
- **Shared image processing.** Specify both `--target-device iphone` and `--target-device ipad` to enable shared sheets. Time optimization keeps individual images. Automatic compression can use lossy Deepmap2 prediction. Set `compression-type` to `lossless` for lossless raster compression. Shared builds handle 16-bit image dithering, Display P3 conversion, SVG path rendering and single-page PDF path replay. Unsupported PDF painting operations produce a warning and retain the original document.
- **Bitmap compression.** With `--optimization space`, the compiler compares LZFSE with Deepmap2 for nonopaque sRGB PNG and TIFF images with automatic or original intent. It checks at least 4096 pixels and 16-bit dimensions. It tries a palette with up to 256 premultiplied colors and can store alpha separately. When the palette overflows, it can compact a single padded bitmap for lossless Deepmap2. For opaque images it can use a direct palette, a single Deepmap tile or reversible Deepmap2 prediction. It keeps only a smaller supported stream. Individual lossless bitmaps default to LZFSE. For raster images, `lossy` uses JPEG quality 90 if the image is opaque and has no geometry. Otherwise it reduces RGB to six bits per channel and preserves alpha. The `automatic` setting keeps the smaller candidate.
- **App icons.** Select an icon set with `--app-icon`. Original grayscale icons with the default gamut use GA8. Generated sizes use BGRA. Below 4096 aligned bytes, the compiler uses row runs if they save space. Larger icons use a single LZFSE stream or row chunks. Supply a universal 1024 × 1024 PNG or separate PNGs for each size and scale. Select additional sets with `--alternate-app-icon` or `--include-all-app-icons`. Both the default behavior and `all` write every generated size. Use `--standalone-icon-behavior none` to omit standalone PNGs. Use `--optimization space` and `--compress-pngs` to increase PNG compression.
- **Metadata and symbols.** The partial plist can include `NSAccentColorName` and `NSWidgetBackgroundColorName`. The compiler generates Objective-C and Swift symbols, extensions, and compatibility types for iOS versions earlier than 17. Use `--export-dependency-info` to record input catalogs and outputs.
- **Data sets.** Supply data files and an optional type identifier. The compiler infers missing types from the extension and can pack PNG data as pixels. Do not use Mach-O code.
- **Icon Composer and SVG symbols.** To compile an Icon Composer package, use `--app-icon AppIcon AppIcon.icon` with `--compile`. The compiler writes CoreUI layer stacks, groups, color and gradient references, and a 1024 × 1024 bitmap for compatibility. It supports SVG, PNG, and JPEG layers, solid fills, directed two-color gradients, position, scale, opacity, blend modes and shadows. It resolves light, dark and tinted specializations before rasterization. Layer settings include lighting, blur, specular placement, translucency and refraction.
- **Custom symbols.** Supply an SF Symbols SVG template with guides in a `.symbolset`. The compiler writes separate glyphs by weight, size and direction. It checks the outlines before enabling interpolation. It records hierarchical and multicolor layers. A plain SVG without template guides remains a static image.

- **Icon appearances.** Include a base image in the app icon set. Dark and tinted images have separate CAR entries. Only the base appearance writes standalone PNGs.
- **Launch images.** Use `--launch-image Start` to select `Start.launchimage`. Supply full-screen PNGs for iPhone or iPad. Use `--output-partial-info-plist` to get the launch image keys.
- **Sprite atlases.** Put PNG or JPEG image sets under `Game.spriteatlas`. By default the compiler writes `Game.atlasc` with an APPL property list and PNG pages. Use `--optimization space` for sheets and sprite links inside `Assets.car`. Give each sprite a unique catalog name in this mode. The packer places additional rows within the page width and extrudes each edge by one pixel. Each input must fit in 1998 × 1998 pixels. Use sRGB without appearance variants for APPL output. CAR sprites support gamut and appearance variants and on-demand tags.
- **On-demand tags.** Run `--print-asset-tag-combinations Assets.xcassets` to list unique tag combinations on asset sets. Use `--enable-on-demand-resources YES --bundle-identifier org.example.app --compile out` to embed tagged images, sprite atlases, symbols, colors, datasets, Metal textures and ARKit groups with their manifests. Use `--asset-pack-output-specifications specs.plist` to supply the output paths and bundle IDs. With this option the caller owns the manifests. Use a trusted specifications file. It selects output directories.
  Set `ON_DEMAND_RESOURCES_INITIAL_INSTALL_TAGS` and `ON_DEMAND_RESOURCES_PREFETCH_ORDER` in the environment. Quote tags that contain spaces. A pack takes the maximum priority of its tags. To prepare HTTP(S) URLs, supply `ASSET_PACK_MANIFEST_URL_PREFIX` with the required separator. The compiler appends the encoded pack filename and keeps the local packs. It does not upload them. Set `SOURCE_DATE_EPOCH` in seconds for reproducible embedded pack modification dates.
- **Messages.** Use `--compile out --bundle-identifier org.example.app.messages --include-sticker-content --stickers-icon-role extension --app-icon Logo --output-partial-info-plist out.plist Set.xcstickers`. Supply a sticker pack and a `Logo.stickersiconset`. The pack accepts PNG, APNG, JPEG and GIF images. A sequence of same-size PNG frames produces an APNG. Use `host-app` for square icons.

## Limitations

Icon Composer preserves SVG layers without fill overrides. It rasterizes recolored artwork. The CAR stores automatic gradients with one stop and system gradients with two. The flattened preview approximates explicit glass effects with backdrop blur, refraction, translucency and edge lighting. The preview samples the refracted backdrop with bilinear interpolation. Translucency increases from the top of the visible glass area. The outside specular setting moves the dark edge onto the backdrop. Shadows and specular placement can differ from Apple output. Symbol templates through version 7 can use vector glyphs. The compiler stores grayscale bitmap caches at 15, 17 and 20 points. It uses `Regular-M` or derives it from matching paths in the small masters. It interpolates margins for additional glyphs. Derived caches require compatible paths. Use `--optimization space` for shared grayscale glyph sheets. The encoder compares Deepmap2 grayscale predictors with packed gray and alpha samples on eligible sheets. For Deepmap2 strips below 4096 uncompressed bytes, the encoder removes the LZVN frame. It stores raw gray and alpha pairs when compression cannot save space. Large sheets outside the single-strip limit retain chunked LZFSE. Single-family builds keep individual glyphs unless space optimization is active. Hidden icon groups stay in the stack with zero opacity and glass disabled on their layers. Messages resources require a working extension. The compiler does not generate an extension executable. Embedded packs do not require a hosting server. Remote delivery and App Store packaging remain outside this compiler. The tests inspect the compiled files on Windows. Device rendering remains unverified.

Unknown iPhone and iPad models use family filtering. Simulator profiles can differ from physical hardware. The selection order is a Rust implementation and has not been compared across Xcode device slices. As a Rust extension, a standalone universal `.mipmapset` compiles as a named 2D texture for iOS. Wide PNG and PDF renditions can use half-float storage. Standard Display P3 icons use 12-bit intermediate values before premultiplication in shared builds. Metal textures can retain high-depth input. HDR gain maps, exact color conversion for arbitrary ICC profiles and pixel parity for all vector renderers remain unverified. ARKit catalog support covers version 1 `.cv3dmap` data. For iOS 27, a standalone `.referenceobject` can be a regular bundle resource for [ARReferenceObject.init(archiveURL:)](https://developer.apple.com/documentation/arkit/arreferenceobject). The compiler cannot encode it in a recognition group. Target context and diagnostic options do not check whether the app meets App Store submission requirements. iOS runtime compatibility of cube maps, ARKit groups, ASTC blocks, localized assets and packed sheets remains unverified.

## Tests

`tests/reference.rs` checks the complete Swift and Objective-C outputs and the normalized symbol index in four modes. The reference fingerprints come from [AssetKit’s actool 27.3 fixtures](https://github.com/xtool-org/AssetKit/tree/661f97b56dfe793079035150d7a697e817c09675/Tests/AssetKitTests/Fixtures/Reference/Symbols). Normalize line endings to LF and replace catalog paths with `CATALOG` before comparing. The test checks the original paths separately.

On macOS, select Xcode and run `cargo test --locked --offline -p xactool --test apple`. This checks the CAR header and icon fields with assetutil, compares image metadata with actool, compares ICNS decoded PNGs with iconutil and decodes Rust LZFSE frames with Apple Compression. These checks do not verify device rendering.

Once the Cargo cache is ready, run `cargo test --locked --offline -p xactool`. The tests read BOM blocks, verify CSI records, and decompress LZFSE data. The TIFF test follows branches and checks the links and repeated keys in the leaves of a 513-image tree.

The synthetic fixtures in `tests/native.rs` check glyph metrics, APNG frames, stack references, material fields and pack manifests.

Run `cargo test --locked --offline --test desktop` to check desktop platform metadata, Mac and universal slot selection, locale keys, generated symbols, standard and master-generated ICNS representations, decoded PNG pixels, named CAR icon descriptors, Icon Composer layer and fallback records and invalid icon sizes.

### Offline Apple catalog comparison

Use a checkout of [rules_applecross](https://github.com/apple-cross-toolchain/rules_applecross/tree/ba79ad844cd1911e77a94601a31b891289156121/tests/actool_catalog) at commit `ba79ad844cd1911e77a94601a31b891289156121`. Disable Git line-ending conversion before checkout. The compiler preserves source bytes in data sets. After the Cargo cache is ready, run these commands on Windows with Python 3.10 or later. Replace `../rules_applecross` with the checkout root.

```powershell
cargo build --offline --locked --release --bin xactool --example car-bitmap
python tests/apple/compare.py target/release/xactool.exe ../rules_applecross --pixels target/release/examples/car-bitmap.exe --expected-count 82 --strict
```

The default check compares metadata and sheet links. Use `--strict` to require byte-identical CSI records. Use `--pixels` to decode both sets of bitmap payloads. The independent Rust decoder handles raw, RLE, LZFSE and Deepmap2 modes 1 through 4. Use `--expected-count` to detect missing catalogs.

On Windows, all 61 simulator and 21 device cases passed. All 1,683 CSI records, 835 links and 308 decoded bitmaps matched. These include 194 Deepmap2 bitmaps. The separate `exact_car` field compares entire files. It was false for all 82 cases. The strict check excludes container layout and other data outside CSI records. Test rendering on Apple hardware separately.

## License notice

The system color and file type tables in `src/car/colors.txt` and `src/car/types.txt` adapt Xcode 27.2 measurements from [rules_applecross](https://github.com/apple-cross-toolchain/rules_applecross/tree/ba79ad844cd1911e77a94601a31b891289156121/tools/apple_tools/crates/actool) under the [Apache License 2.0](LICENSE). The color table selects platform rows and orders appearance values. The type table maps file extensions to identifiers.

The following MIT license covers the SVG template parser in `src/glyph.rs`.

MIT License

Copyright (c) 2026 Matin Zadeh Dolatabad

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

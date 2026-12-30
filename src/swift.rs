//! Synchronous C boundary. No pointer crosses the lifetime of the call.
use super::*;
use std::ffi::c_void;
type Emit = extern "C" fn(*mut c_void, u8, *const u8, usize, *const u8, usize);
type Render = extern "C" fn(*mut c_void, *const u8, usize, u32, u32, *mut u8, usize) -> bool;

#[derive(serde::Deserialize)]
#[serde(tag = "mode")]
enum Request {
    Catalogs {
        inputs: Vec<PathBuf>,
        target: String,
        devices: Vec<String>,
        icon: Option<String>,
        auto: bool,
    },
    Tool {
        arguments: Vec<String>,
        directory: PathBuf,
    },
}

fn invoke(
    request: Request,
    render: Option<SvgRasterizer>,
    send: &dyn Fn(u8, &str, &[u8]),
) -> Result<bool> {
    match request {
        Request::Catalogs {
            inputs,
            target,
            devices,
            icon,
            auto,
        } => {
            let compiler = XCAssetCompiler {
                deployment_target: target,
                target_devices: devices,
                rasterizer: render,
            };
            let result = compiler.build(inputs, icon, auto)?;
            for (name, data) in result.files {
                send(0, name.to_str().context("Non-UTF8 output path")?, &data);
            }
            send(1, "", &result.info_plist);
            for warning in result.warnings {
                send(2, "", warning.to_string().as_bytes());
            }
            Ok(true)
        }
        Request::Tool {
            arguments,
            directory,
        } => {
            ensure!(
                directory.is_absolute() && directory.is_dir(),
                "Expected an absolute working directory"
            );
            let mut args = match Args::try_parse_from(
                std::iter::once("xactool".to_owned()).chain(arguments),
            ) {
                Ok(args) => args,
                Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
                    send(3, "", e.to_string().as_bytes());
                    return Ok(true);
                }
                Err(e) => return Err(e.into()),
            };
            for path in args
                .inputs
                .iter_mut()
                .chain(&mut args.compile)
                .chain(&mut args.export_dependency_info)
                .chain(&mut args.output_partial_info_plist)
                .chain(&mut args.flattened_app_icon_path)
                .chain(&mut args.generate_swift_asset_symbols)
                .chain(&mut args.generate_objc_asset_symbols)
                .chain(&mut args.generate_asset_symbol_index)
                .chain(&mut args.asset_pack_output_specifications)
            {
                *path = directory.join(&*path);
            }
            for spec in &mut args.sticker_pack_strings_file {
                let mut parts = spec.splitn(3, ':');
                if let (Some(pack), Some(locale), Some(path)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    *spec = format!("{pack}:{locale}:{}", directory.join(path).display());
                }
            }
            let (report, format) = execute_args(args, render);
            let mut bytes = vec![];
            report.write(&format, &mut bytes)?;
            send(3, "", &bytes);
            Ok(report.errors.is_empty())
        }
    }
}

/// # Safety
/// The caller owns a readable JSON buffer and a live context for both callbacks.
/// Callbacks must copy borrowed bytes before returning and never unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xactool_run(
    data: *const u8,
    len: usize,
    ctx: *mut c_void,
    emit: Emit,
    render: Option<Render>,
) -> bool {
    let send = |kind, name: &str, bytes: &[u8]| {
        emit(
            ctx,
            kind,
            name.as_ptr(),
            name.len(),
            bytes.as_ptr(),
            bytes.len(),
        )
    };
    let run = || -> Result<bool> {
        ensure!(
            !data.is_null() && len <= isize::MAX as usize,
            "Invalid request"
        );
        // SAFETY: the caller keeps the request alive until this call returns.
        let request = serde_json::from_slice(unsafe { std::slice::from_raw_parts(data, len) })?;
        let renderer = render.map(|callback| {
            Box::new(move |svg: &[u8], w, h, out: &mut [u8]| {
                ensure!(
                    callback(
                        ctx,
                        svg.as_ptr(),
                        svg.len(),
                        w,
                        h,
                        out.as_mut_ptr(),
                        out.len()
                    ),
                    "Swift SVG rendering failed"
                );
                Ok(())
            }) as SvgRasterizer
        });
        invoke(request, renderer, &send)
    };
    match std::panic::catch_unwind(run) {
        Ok(Ok(ok)) => ok,
        Ok(Err(e)) => {
            send(4, "", format!("{e:#}").as_bytes());
            false
        }
        Err(_) => {
            send(4, "", b"Internal compiler failure");
            false
        }
    }
}

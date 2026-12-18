//! Stable WASI 0.2 and 0.3 filesystem host interfaces.

#[allow(clippy::wildcard_imports)]
use super::*;
use fs_set_times::{SetTimes, SystemTimeSpec};
mod streams_03;

pub(super) fn add_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    add_preopens(linker, context, version);
    add_types(linker, context, version);
}

fn add_preopens(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:filesystem/preopens@{version}");
    let context = Arc::clone(context);
    define_resource(
        linker,
        &interface,
        "get-directories",
        move |_store, host, values| {
            expect_no_arguments(values)?;
            let mut directories = Vec::with_capacity(context.preopens.len());
            for (descriptor, guest) in &context.preopens {
                directories.push(CanonicalValue::Tuple(vec![
                    host.new_owned_result_payload(Arc::clone(descriptor))?,
                    CanonicalValue::String(guest.clone()),
                ]));
            }
            Ok(Some(CanonicalValue::List(directories)))
        },
    );
}

fn add_types(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:filesystem/types@{version}");
    if WASI_03_SUPPORTED_VERSIONS.contains(&version) {
        streams_03::add_to_linker(linker, context, &interface);
    } else {
        add_descriptor_streams(linker, context, &interface);
        add_directory_stream(linker, &interface);
    }
    add_descriptor_io(linker, context, &interface);
    add_descriptor_metadata(linker, &interface);
    add_descriptor_paths(linker, &interface);
    define_resource(
        linker,
        &interface,
        "filesystem-error-code",
        |_store, host, values| {
            let [error] = values else {
                return Err(host_error(
                    "filesystem-error-code expects one error resource",
                ));
            };
            let error = host.resource::<IoError>(error)?;
            Ok(Some(CanonicalValue::Option(error.filesystem_code.map(
                |code| Box::new(CanonicalValue::Enum(code.to_owned())),
            ))))
        },
    );
}

fn add_descriptor_streams(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, interface: &str) {
    let read_context = Arc::clone(context);
    define_resource(
        linker,
        interface,
        "[method]descriptor.read-via-stream",
        move |_store, host, values| {
            let [descriptor, CanonicalValue::U64(offset)] = values else {
                return Err(host_error(
                    "descriptor.read-via-stream expects self and offset",
                ));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let result = read_file(
                &descriptor,
                read_context.max_stream_bytes,
                *offset,
                read_context.max_stream_bytes,
            );
            match result {
                Ok((bytes, _)) => Ok(Some(fs_ok(Some(
                    host.new_owned_result_payload(InputStream::buffered(bytes))?,
                )))),
                Err(code) => Ok(Some(fs_err(code))),
            }
        },
    );
    for (name, append) in [("write-via-stream", false), ("append-via-stream", true)] {
        define_resource(
            linker,
            interface,
            format!("[method]descriptor.{name}"),
            move |_store, host, values| {
                let (descriptor_value, offset) = if append {
                    let [descriptor] = values else {
                        return Err(host_error("append-via-stream expects self"));
                    };
                    (descriptor, 0)
                } else {
                    let [descriptor, CanonicalValue::U64(offset)] = values else {
                        return Err(host_error("write-via-stream expects self and offset"));
                    };
                    (descriptor, *offset)
                };
                let descriptor = host.resource::<FsDescriptor>(descriptor_value)?;
                if !descriptor.writable {
                    return Ok(Some(fs_err("read-only")));
                }
                let FsNode::File(file) = &descriptor.node else {
                    return Ok(Some(fs_err("is-directory")));
                };
                Ok(Some(fs_ok(Some(host.new_owned_result_payload(
                    Arc::new(Mutex::new(OutputStream {
                        bytes: Vec::new(),
                        permit: 0,
                        tee: None,
                        target: Some(OutputTarget::File(FileOutputTarget {
                            file: Arc::clone(file),
                            position: offset,
                            append,
                        })),
                    })),
                )?))))
            },
        );
    }
}

#[allow(clippy::too_many_lines)]
fn add_descriptor_io(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, interface: &str) {
    let read_context = Arc::clone(context);
    define_resource(
        linker,
        interface,
        "[method]descriptor.read",
        move |_store, host, values| {
            let [
                descriptor,
                CanonicalValue::U64(length),
                CanonicalValue::U64(offset),
            ] = values
            else {
                return Err(host_error(
                    "descriptor.read expects self, length and offset",
                ));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(
                match read_file(&descriptor, read_context.max_stream_bytes, *offset, *length) {
                    Ok((bytes, eof)) => fs_ok(Some(CanonicalValue::Tuple(vec![
                        byte_list(bytes),
                        CanonicalValue::Bool(eof),
                    ]))),
                    Err(code) => fs_err(code),
                },
            ))
        },
    );
    let write_context = Arc::clone(context);
    define_resource(
        linker,
        interface,
        "[method]descriptor.write",
        move |_store, host, values| {
            let [
                descriptor,
                CanonicalValue::List(buffer),
                CanonicalValue::U64(offset),
            ] = values
            else {
                return Err(host_error(
                    "descriptor.write expects self, bytes and offset",
                ));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let bytes = canonical_bytes(buffer)?;
            if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > write_context.max_stream_bytes {
                return Err(host_error("filesystem write exceeds configured limit"));
            }
            Ok(Some(match write_file(&descriptor, *offset, &bytes) {
                Ok(length) => fs_ok(Some(CanonicalValue::U64(length))),
                Err(code) => fs_err(code),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.advise",
        |_store, host, values| {
            let [
                descriptor,
                CanonicalValue::U64(_),
                CanonicalValue::U64(_),
                CanonicalValue::Enum(_),
            ] = values
            else {
                return Err(host_error("descriptor.advise arguments are invalid"));
            };
            host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(fs_ok(None)))
        },
    );
    for (name, data_only) in [("sync", false), ("sync-data", true)] {
        define_resource(
            linker,
            interface,
            format!("[method]descriptor.{name}"),
            move |_store, host, values| {
                let [descriptor] = values else {
                    return Err(host_error("descriptor sync expects self"));
                };
                let descriptor = host.resource::<FsDescriptor>(descriptor)?;
                let result = match &descriptor.node {
                    FsNode::File(file) if data_only => lock_result(file).and_then(|file| {
                        file.sync_data()
                            .map_err(|error| host_error(&error.to_string()))
                    }),
                    FsNode::File(file) => lock_result(file).and_then(|file| {
                        file.sync_all()
                            .map_err(|error| host_error(&error.to_string()))
                    }),
                    FsNode::Directory(_) => Ok(()),
                };
                Ok(Some(if result.is_ok() {
                    fs_ok(None)
                } else {
                    fs_err("io")
                }))
            },
        );
    }
    define_resource(
        linker,
        interface,
        "[method]descriptor.set-size",
        |_store, host, values| {
            let [descriptor, CanonicalValue::U64(size)] = values else {
                return Err(host_error("descriptor.set-size expects self and size"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            if !descriptor.writable {
                return Ok(Some(fs_err("read-only")));
            }
            let result = match &descriptor.node {
                FsNode::File(file) => lock_result(file).and_then(|file| {
                    file.set_len(*size)
                        .map_err(|error| host_error(&error.to_string()))
                }),
                FsNode::Directory(_) => return Ok(Some(fs_err("is-directory"))),
            };
            Ok(Some(if result.is_ok() {
                fs_ok(None)
            } else {
                fs_err("io")
            }))
        },
    );
}

#[allow(clippy::too_many_lines)]
fn add_descriptor_metadata(linker: &mut ComponentLinker, interface: &str) {
    let preview3 = is_preview3(interface);
    define_resource(
        linker,
        interface,
        "[method]descriptor.get-flags",
        |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("descriptor.get-flags expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(fs_ok(Some(descriptor_flags(&descriptor)))))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.get-type",
        move |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("descriptor.get-type expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(fs_ok(Some(descriptor_type_value(
                descriptor_type(&descriptor),
                preview3,
            )))))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.stat",
        move |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("descriptor.stat expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(match descriptor_metadata(&descriptor) {
                Ok(metadata) => fs_ok(Some(stat_value(&metadata, preview3))),
                Err(code) => fs_err(code),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.metadata-hash",
        |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("descriptor.metadata-hash expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            Ok(Some(match descriptor_metadata(&descriptor) {
                Ok(metadata) => fs_ok(Some(metadata_hash_value(&metadata))),
                Err(code) => fs_err(code),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.is-same-object",
        |_store, host, values| {
            let [left, right] = values else {
                return Err(host_error(
                    "descriptor.is-same-object expects self and other",
                ));
            };
            let left = host.resource::<FsDescriptor>(left)?;
            let right = host.resource::<FsDescriptor>(right)?;
            Ok(Some(CanonicalValue::Bool(
                match (&left.node, &right.node) {
                    (FsNode::Directory(left), FsNode::Directory(right)) => Arc::ptr_eq(left, right),
                    (FsNode::File(left), FsNode::File(right)) => Arc::ptr_eq(left, right),
                    _ => false,
                },
            )))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.set-times",
        |_store, host, values| {
            let [descriptor, access, modification] = values else {
                return Err(host_error("descriptor.set-times arguments are invalid"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            if !descriptor.writable && !descriptor.mutate_directory {
                return Ok(Some(fs_err("read-only")));
            }
            let (Ok(access), Ok(modification)) =
                (timestamp_spec(access), timestamp_spec(modification))
            else {
                return Ok(Some(fs_err("invalid")));
            };
            let result = match &descriptor.node {
                FsNode::Directory(directory) => directory.set_times(access, modification),
                FsNode::File(file) => lock(file).set_times(access, modification),
            };
            Ok(Some(match result {
                Ok(()) => fs_ok(None),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.set-times-at",
        |_store, host, values| {
            let [
                descriptor,
                CanonicalValue::Flags(path_flags),
                CanonicalValue::String(path),
                access,
                modification,
            ] = values
            else {
                return Err(host_error("descriptor.set-times-at arguments are invalid"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            if !descriptor.mutate_directory {
                return Ok(Some(fs_err("read-only")));
            }
            let Ok(path) = relative_path(path) else {
                return Ok(Some(fs_err("not-permitted")));
            };
            let Some(directory) = directory(&descriptor) else {
                return Ok(Some(fs_err("not-directory")));
            };
            let (Ok(access), Ok(modification)) =
                (timestamp_spec(access), timestamp_spec(modification))
            else {
                return Ok(Some(fs_err("invalid")));
            };
            let result = if has_flag(path_flags, "symlink-follow") {
                set_path_times(directory, path, access, modification)
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "setting symlink timestamps is not supported",
                ))
            };
            Ok(Some(match result {
                Ok(()) => fs_ok(None),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
}

#[allow(clippy::too_many_lines)]
fn add_descriptor_paths(linker: &mut ComponentLinker, interface: &str) {
    add_open_at(linker, interface);
    add_stat_at(linker, interface);
    for (name, operation) in [
        ("create-directory-at", PathOperation::CreateDirectory),
        ("remove-directory-at", PathOperation::RemoveDirectory),
        ("unlink-file-at", PathOperation::UnlinkFile),
        ("readlink-at", PathOperation::Readlink),
    ] {
        define_resource(
            linker,
            interface,
            format!("[method]descriptor.{name}"),
            move |_store, host, values| path_operation(host, values, operation),
        );
    }
    define_resource(
        linker,
        interface,
        "[method]descriptor.rename-at",
        |_store, host, values| {
            let [
                source,
                CanonicalValue::String(old_path),
                destination,
                CanonicalValue::String(new_path),
            ] = values
            else {
                return Err(host_error("descriptor.rename-at arguments are invalid"));
            };
            let source = host.resource::<FsDescriptor>(source)?;
            let destination = host.resource::<FsDescriptor>(destination)?;
            let (Ok(old_path), Ok(new_path)) = (relative_path(old_path), relative_path(new_path))
            else {
                return Ok(Some(fs_err("not-permitted")));
            };
            if !source.mutate_directory || !destination.mutate_directory {
                return Ok(Some(fs_err("read-only")));
            }
            let (Some(source), Some(destination)) = (directory(&source), directory(&destination))
            else {
                return Ok(Some(fs_err("not-directory")));
            };
            Ok(Some(match source.rename(old_path, destination, new_path) {
                Ok(()) => fs_ok(None),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.link-at",
        |_store, host, values| {
            let [
                source,
                CanonicalValue::Flags(_),
                CanonicalValue::String(old_path),
                destination,
                CanonicalValue::String(new_path),
            ] = values
            else {
                return Err(host_error("descriptor.link-at arguments are invalid"));
            };
            let source = host.resource::<FsDescriptor>(source)?;
            let destination = host.resource::<FsDescriptor>(destination)?;
            let (Ok(old_path), Ok(new_path)) = (relative_path(old_path), relative_path(new_path))
            else {
                return Ok(Some(fs_err("not-permitted")));
            };
            if !destination.mutate_directory {
                return Ok(Some(fs_err("read-only")));
            }
            let (Some(source), Some(destination)) = (directory(&source), directory(&destination))
            else {
                return Ok(Some(fs_err("not-directory")));
            };
            Ok(Some(
                match source.hard_link(old_path, destination, new_path) {
                    Ok(()) => fs_ok(None),
                    Err(error) => fs_err(io_code(&error)),
                },
            ))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.symlink-at",
        |_store, host, values| {
            let [
                descriptor,
                CanonicalValue::String(old_path),
                CanonicalValue::String(new_path),
            ] = values
            else {
                return Err(host_error("descriptor.symlink-at arguments are invalid"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let Ok(new_path) = relative_path(new_path) else {
                return Ok(Some(fs_err("not-permitted")));
            };
            if !descriptor.mutate_directory {
                return Ok(Some(fs_err("read-only")));
            }
            let Some(directory) = directory(&descriptor) else {
                return Ok(Some(fs_err("not-directory")));
            };
            Ok(Some(match create_symlink(directory, old_path, new_path) {
                Ok(()) => fs_ok(None),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
}

fn add_open_at(linker: &mut ComponentLinker, interface: &str) {
    define_resource(
        linker,
        interface,
        "[method]descriptor.open-at",
        |_store, host, values| {
            let [
                base,
                CanonicalValue::Flags(_path_flags),
                CanonicalValue::String(path),
                CanonicalValue::Flags(open_flags),
                CanonicalValue::Flags(flags),
            ] = values
            else {
                return Err(host_error("descriptor.open-at arguments are invalid"));
            };
            let base = host.resource::<FsDescriptor>(base)?;
            let Ok(path) = relative_path(path) else {
                return Ok(Some(fs_err("not-permitted")));
            };
            let Some(directory) = directory(&base) else {
                return Ok(Some(fs_err("not-directory")));
            };
            let writable = has_flag(flags, "write");
            let mutate = has_flag(flags, "mutate-directory");
            if (writable
                || mutate
                || has_flag(open_flags, "create")
                || has_flag(open_flags, "truncate"))
                && !base.mutate_directory
            {
                return Ok(Some(fs_err("read-only")));
            }
            let descriptor = if has_flag(open_flags, "directory") {
                directory.open_dir(path).map(|directory| FsDescriptor {
                    node: FsNode::Directory(Arc::new(directory)),
                    append: None,
                    readable: has_flag(flags, "read"),
                    writable,
                    mutate_directory: mutate,
                })
            } else {
                let mut options = OpenOptions::new();
                let creates_or_truncates =
                    has_flag(open_flags, "create") || has_flag(open_flags, "truncate");
                options
                    .read(has_flag(flags, "read"))
                    .write(writable || creates_or_truncates)
                    .create(has_flag(open_flags, "create"))
                    .create_new(has_flag(open_flags, "exclusive"))
                    .truncate(has_flag(open_flags, "truncate"));
                directory.open_with(path, &options).and_then(|file| {
                    let append = if writable {
                        let mut append_options = OpenOptions::new();
                        append_options.append(true);
                        Some(Arc::new(Mutex::new(
                            directory.open_with(path, &append_options)?,
                        )))
                    } else {
                        None
                    };
                    Ok(FsDescriptor {
                        node: FsNode::File(Arc::new(Mutex::new(file))),
                        append,
                        readable: has_flag(flags, "read"),
                        writable,
                        mutate_directory: false,
                    })
                })
            };
            Ok(Some(match descriptor {
                Ok(descriptor) => fs_ok(Some(host.new_owned_result_payload(Arc::new(descriptor))?)),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
}

fn add_stat_at(linker: &mut ComponentLinker, interface: &str) {
    let preview3 = is_preview3(interface);
    define_resource(
        linker,
        interface,
        "[method]descriptor.stat-at",
        move |_store, host, values| {
            let [
                base,
                CanonicalValue::Flags(path_flags),
                CanonicalValue::String(path),
            ] = values
            else {
                return Err(host_error("descriptor.stat-at arguments are invalid"));
            };
            let base = host.resource::<FsDescriptor>(base)?;
            let Ok(path) = relative_path(path) else {
                return Ok(Some(fs_err("not-permitted")));
            };
            let Some(directory) = directory(&base) else {
                return Ok(Some(fs_err("not-directory")));
            };
            let metadata = if has_flag(path_flags, "symlink-follow") {
                directory.metadata(path)
            } else {
                directory.symlink_metadata(path)
            };
            Ok(Some(match metadata {
                Ok(metadata) => fs_ok(Some(stat_value(&metadata, preview3))),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]descriptor.metadata-hash-at",
        |_store, host, values| {
            let [base, CanonicalValue::Flags(_), CanonicalValue::String(path)] = values else {
                return Err(host_error(
                    "descriptor.metadata-hash-at arguments are invalid",
                ));
            };
            let base = host.resource::<FsDescriptor>(base)?;
            let Ok(path) = relative_path(path) else {
                return Ok(Some(fs_err("not-permitted")));
            };
            let Some(directory) = directory(&base) else {
                return Ok(Some(fs_err("not-directory")));
            };
            Ok(Some(match directory.metadata(path) {
                Ok(metadata) => fs_ok(Some(metadata_hash_value(&metadata))),
                Err(error) => fs_err(io_code(&error)),
            }))
        },
    );
}

#[derive(Clone, Copy)]
enum PathOperation {
    CreateDirectory,
    RemoveDirectory,
    UnlinkFile,
    Readlink,
}

fn path_operation(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    operation: PathOperation,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let [descriptor, CanonicalValue::String(path)] = values else {
        return Err(host_error(
            "filesystem path operation arguments are invalid",
        ));
    };
    let descriptor = host.resource::<FsDescriptor>(descriptor)?;
    let Ok(path) = relative_path(path) else {
        return Ok(Some(fs_err("not-permitted")));
    };
    let Some(directory) = directory(&descriptor) else {
        return Ok(Some(fs_err("not-directory")));
    };
    if !matches!(operation, PathOperation::Readlink) && !descriptor.mutate_directory {
        return Ok(Some(fs_err("read-only")));
    }
    match operation {
        PathOperation::CreateDirectory => Ok(Some(match directory.create_dir(path) {
            Ok(()) => fs_ok(None),
            Err(error) => fs_err(io_code(&error)),
        })),
        PathOperation::RemoveDirectory => Ok(Some(match directory.remove_dir(path) {
            Ok(()) => fs_ok(None),
            Err(error) => fs_err(io_code(&error)),
        })),
        PathOperation::UnlinkFile => Ok(Some(match directory.remove_file(path) {
            Ok(()) => fs_ok(None),
            Err(error) => fs_err(io_code(&error)),
        })),
        PathOperation::Readlink => Ok(Some(match directory.read_link(path) {
            Ok(path) if path.is_absolute() => fs_err("not-permitted"),
            Ok(path) => fs_ok(Some(CanonicalValue::String(
                path.to_string_lossy().into_owned(),
            ))),
            Err(error) => fs_err(io_code(&error)),
        })),
    }
}

fn add_directory_stream(linker: &mut ComponentLinker, interface: &str) {
    define_resource(
        linker,
        interface,
        "[method]descriptor.read-directory",
        |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("descriptor.read-directory expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let Some(directory) = directory(&descriptor) else {
                return Ok(Some(fs_err("not-directory")));
            };
            let mut entries = Vec::new();
            let iterator = match directory.entries() {
                Ok(entries) => entries,
                Err(error) => return Ok(Some(fs_err(io_code(&error)))),
            };
            for entry in iterator {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => return Ok(Some(fs_err(io_code(&error)))),
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if matches!(name.as_str(), "." | "..") {
                    continue;
                }
                let kind = entry.file_type().map(file_type_name).unwrap_or("unknown");
                entries.push((name, kind));
            }
            Ok(Some(fs_ok(Some(host.new_owned_result_payload(
                Arc::new(Mutex::new(DirectoryEntryStream { entries, cursor: 0 })),
            )?))))
        },
    );
    define_resource(
        linker,
        interface,
        "[method]directory-entry-stream.read-directory-entry",
        |_store, host, values| {
            let [stream] = values else {
                return Err(host_error("read-directory-entry expects self"));
            };
            let stream = host.resource::<Mutex<DirectoryEntryStream>>(stream)?;
            let mut stream = lock_result(&stream)?;
            let entry = stream.entries.get(stream.cursor).cloned();
            if entry.is_some() {
                stream.cursor += 1;
            }
            Ok(Some(fs_ok(Some(CanonicalValue::Option(entry.map(
                |(name, kind)| {
                    Box::new(CanonicalValue::Record(vec![
                        ("type".into(), CanonicalValue::Enum(kind.into())),
                        ("name".into(), CanonicalValue::String(name)),
                    ]))
                },
            ))))))
        },
    );
}

fn read_file(
    descriptor: &FsDescriptor,
    limit: u64,
    offset: u64,
    length: u64,
) -> Result<(Vec<u8>, bool), &'static str> {
    if !descriptor.readable {
        return Err("access");
    }
    if length > limit {
        return Err("file-too-large");
    }
    let FsNode::File(file) = &descriptor.node else {
        return Err("is-directory");
    };
    let mut file = lock(file);
    file.seek(SeekFrom::Start(offset)).map_err(|_| "io")?;
    let mut bytes = vec![0; usize::try_from(length).map_err(|_| "overflow")?];
    let count = file.read(&mut bytes).map_err(|_| "io")?;
    bytes.truncate(count);
    Ok((bytes, u64::try_from(count).unwrap_or(u64::MAX) < length))
}

fn write_file(descriptor: &FsDescriptor, offset: u64, bytes: &[u8]) -> Result<u64, &'static str> {
    if !descriptor.writable {
        return Err("read-only");
    }
    let FsNode::File(file) = &descriptor.node else {
        return Err("is-directory");
    };
    let mut file = lock(file);
    file.seek(SeekFrom::Start(offset)).map_err(|_| "io")?;
    file.write_all(bytes).map_err(|_| "io")?;
    u64::try_from(bytes.len()).map_err(|_| "overflow")
}

fn descriptor_metadata(descriptor: &FsDescriptor) -> Result<cap_std::fs::Metadata, &'static str> {
    match &descriptor.node {
        FsNode::Directory(directory) => directory.dir_metadata().map_err(|_| "io"),
        FsNode::File(file) => lock(file).metadata().map_err(|_| "io"),
    }
}

fn descriptor_type(descriptor: &FsDescriptor) -> &'static str {
    match descriptor.node {
        FsNode::Directory(_) => "directory",
        FsNode::File(_) => "regular-file",
    }
}

// Preview 3 uses a variant with an extensible `other(option<string>)` case.
fn descriptor_type_value(kind: &str, preview3: bool) -> CanonicalValue {
    if !preview3 {
        return CanonicalValue::Enum(kind.into());
    }
    if kind == "unknown" {
        CanonicalValue::Variant {
            case: "other".into(),
            payload: Some(Box::new(CanonicalValue::Option(None))),
        }
    } else {
        CanonicalValue::Variant {
            case: kind.into(),
            payload: None,
        }
    }
}

fn descriptor_flags(descriptor: &FsDescriptor) -> CanonicalValue {
    let mut flags = Vec::new();
    if descriptor.readable {
        flags.push("read".into());
    }
    if descriptor.writable {
        flags.push("write".into());
    }
    if descriptor.mutate_directory {
        flags.push("mutate-directory".into());
    }
    CanonicalValue::Flags(flags)
}

fn timestamp_spec(value: &CanonicalValue) -> Result<Option<SystemTimeSpec>, ()> {
    let CanonicalValue::Variant { case, payload } = value else {
        return Err(());
    };
    match (case.as_str(), payload.as_deref()) {
        ("no-change", None) => Ok(None),
        ("now", None) => Ok(Some(SystemTimeSpec::SymbolicNow)),
        ("timestamp", Some(CanonicalValue::Record(fields))) => {
            let nanoseconds = record_u32(fields, "nanoseconds")?;
            if nanoseconds >= 1_000_000_000 {
                return Err(());
            }
            let time = fields
                .iter()
                .find(|(field, _)| field == "seconds")
                .and_then(|(_, value)| match value {
                    CanonicalValue::U64(seconds) => {
                        UNIX_EPOCH.checked_add(Duration::from_secs(*seconds))
                    }
                    CanonicalValue::S64(seconds) if *seconds < 0 => {
                        UNIX_EPOCH.checked_sub(Duration::from_secs(seconds.unsigned_abs()))
                    }
                    CanonicalValue::S64(seconds) => {
                        UNIX_EPOCH.checked_add(Duration::from_secs(seconds.unsigned_abs()))
                    }
                    _ => None,
                })
                .and_then(|time| time.checked_add(Duration::from_nanos(u64::from(nanoseconds))))
                .ok_or(())?;
            Ok(Some(SystemTimeSpec::Absolute(time)))
        }
        _ => Err(()),
    }
}

fn record_u32(fields: &[(String, CanonicalValue)], name: &str) -> Result<u32, ()> {
    fields
        .iter()
        .find_map(|(field, value)| (field == name).then_some(value))
        .and_then(|value| match value {
            CanonicalValue::U32(value) => Some(*value),
            _ => None,
        })
        .ok_or(())
}

fn set_path_times(
    directory: &Dir,
    path: &Path,
    access: Option<SystemTimeSpec>,
    modification: Option<SystemTimeSpec>,
) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    match directory.open_with(path, &options) {
        Ok(file) => file.set_times(access, modification),
        Err(file_error) => match directory.open_dir(path) {
            Ok(child) => child.set_times(access, modification),
            Err(_) => Err(file_error),
        },
    }
}

#[cfg(not(windows))]
fn create_symlink(directory: &Dir, target: &str, link: &Path) -> std::io::Result<()> {
    directory.symlink_contents(target, link)
}

#[cfg(windows)]
fn create_symlink(directory: &Dir, target: &str, link: &Path) -> std::io::Result<()> {
    if directory
        .metadata(target)
        .is_ok_and(|metadata| metadata.is_dir())
    {
        directory.symlink_dir(target, link)
    } else {
        directory.symlink_file(target, link)
    }
}

fn stat_value(metadata: &cap_std::fs::Metadata, preview3: bool) -> CanonicalValue {
    CanonicalValue::Record(vec![
        (
            "type".into(),
            descriptor_type_value(file_type_name(metadata.file_type()), preview3),
        ),
        ("link-count".into(), CanonicalValue::U64(1)),
        ("size".into(), CanonicalValue::U64(metadata.len())),
        (
            "data-access-timestamp".into(),
            system_time_option(
                metadata
                    .accessed()
                    .ok()
                    .map(cap_std::time::SystemTime::into_std),
                preview3,
            ),
        ),
        (
            "data-modification-timestamp".into(),
            system_time_option(
                metadata
                    .modified()
                    .ok()
                    .map(cap_std::time::SystemTime::into_std),
                preview3,
            ),
        ),
        (
            "status-change-timestamp".into(),
            CanonicalValue::Option(None),
        ),
    ])
}

fn system_time_option(time: Option<SystemTime>, preview3: bool) -> CanonicalValue {
    CanonicalValue::Option(time.and_then(|time| {
        let duration = time.duration_since(UNIX_EPOCH);
        if !preview3 {
            return datetime_value(duration.ok()?.as_nanos()).ok().map(Box::new);
        }
        let nanos = match duration {
            Ok(value) => i128::try_from(value.as_nanos()).ok()?,
            Err(before) => -i128::try_from(before.duration().as_nanos()).ok()?,
        };
        // A negative instant still carries a positive subsecond fraction.
        let seconds = i64::try_from(nanos.div_euclid(1_000_000_000)).ok()?;
        let nanos = u32::try_from(nanos.rem_euclid(1_000_000_000)).ok()?;
        Some(Box::new(CanonicalValue::Record(vec![
            ("seconds".into(), CanonicalValue::S64(seconds)),
            ("nanoseconds".into(), CanonicalValue::U32(nanos)),
        ])))
    }))
}

fn metadata_hash_value(metadata: &cap_std::fs::Metadata) -> CanonicalValue {
    let mut digest = Sha256::new();
    digest.update(metadata.len().to_le_bytes());
    digest.update(file_type_name(metadata.file_type()).as_bytes());
    if let Ok(modified) = metadata
        .modified()
        .map(cap_std::time::SystemTime::into_std)
        .and_then(|time| {
            time.duration_since(UNIX_EPOCH)
                .map_err(std::io::Error::other)
        })
    {
        digest.update(modified.as_nanos().to_le_bytes());
    }
    let digest = digest.finalize();
    CanonicalValue::Record(vec![
        (
            "lower".into(),
            CanonicalValue::U64(u64::from_le_bytes(
                digest[0..8].try_into().unwrap_or([0; 8]),
            )),
        ),
        (
            "upper".into(),
            CanonicalValue::U64(u64::from_le_bytes(
                digest[8..16].try_into().unwrap_or([0; 8]),
            )),
        ),
    ])
}

fn file_type_name(file_type: cap_std::fs::FileType) -> &'static str {
    if file_type.is_dir() {
        "directory"
    } else if file_type.is_file() {
        "regular-file"
    } else if file_type.is_symlink() {
        "symbolic-link"
    } else {
        "unknown"
    }
}

fn relative_path(path: &str) -> Result<&Path, ()> {
    let path = Path::new(path);
    if path.as_os_str().is_empty() || path.to_string_lossy().contains(['\\', '\0']) {
        return Err(());
    }
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return Err(()),
        }
    }
    Ok(path)
}

fn directory(descriptor: &FsDescriptor) -> Option<&Dir> {
    match &descriptor.node {
        FsNode::Directory(directory) => Some(directory),
        FsNode::File(_) => None,
    }
}

fn has_flag(flags: &[String], expected: &str) -> bool {
    flags.iter().any(|flag| flag == expected)
}

fn fs_ok(payload: Option<CanonicalValue>) -> CanonicalValue {
    CanonicalValue::Result {
        ok: true,
        payload: payload.map(Box::new),
    }
}

fn fs_err(code: &'static str) -> CanonicalValue {
    CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(CanonicalValue::Enum(code.into()))),
    }
}

fn io_code(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "no-entry",
        std::io::ErrorKind::PermissionDenied => "not-permitted",
        std::io::ErrorKind::AlreadyExists => "exist",
        std::io::ErrorKind::InvalidInput => "invalid",
        std::io::ErrorKind::InvalidData => "illegal-byte-sequence",
        std::io::ErrorKind::Unsupported => "unsupported",
        std::io::ErrorKind::WouldBlock => "would-block",
        std::io::ErrorKind::WriteZero | std::io::ErrorKind::BrokenPipe => "pipe",
        std::io::ErrorKind::OutOfMemory => "insufficient-memory",
        _ => "io",
    }
}

fn byte_list(bytes: Vec<u8>) -> CanonicalValue {
    CanonicalValue::List(bytes.into_iter().map(CanonicalValue::U8).collect())
}

fn is_preview3(interface: &str) -> bool {
    interface
        .rsplit_once('@')
        .is_some_and(|(_, version)| WASI_03_SUPPORTED_VERSIONS.contains(&version))
}

fn normalize_error(mut value: CanonicalValue, variant: bool) -> CanonicalValue {
    if variant {
        if let CanonicalValue::Result {
            ok: false,
            payload: Some(payload),
        } = &mut value
        {
            if let CanonicalValue::Enum(case) = payload.as_ref() {
                **payload = CanonicalValue::Variant {
                    case: if case == "would-block" {
                        "io".into()
                    } else {
                        case.clone()
                    },
                    payload: None,
                };
            }
        }
    }
    value
}

fn define_resource(
    linker: &mut ComponentLinker,
    interface: impl AsRef<str>,
    name: impl Into<String>,
    callback: impl Fn(
        &mut wasmd::Store,
        &wasmd::ComponentHostContext,
        &[CanonicalValue],
    ) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError>
    + Send
    + Sync
    + 'static,
) {
    let variant = is_preview3(interface.as_ref());
    linker.define_instance_resource_func(interface.as_ref(), name, move |store, host, values| {
        callback(store, host, values)
            .map(|result| result.map(|value| normalize_error(value, variant)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_values_follow_the_imported_wasi_version() {
        for (version, preview3) in [("0.2.3", false), ("0.3.0", true), ("0.3.3", true)] {
            let interface = format!("wasi:filesystem/types@{version}");
            assert_eq!(is_preview3(&interface), preview3);
            let kind = |name: &str| {
                if preview3 {
                    CanonicalValue::Variant {
                        case: name.into(),
                        payload: None,
                    }
                } else {
                    CanonicalValue::Enum(name.into())
                }
            };
            assert_eq!(
                descriptor_type_value("directory", preview3),
                kind("directory")
            );
            assert_eq!(
                normalize_error(fs_err("no-entry"), preview3),
                CanonicalValue::Result {
                    ok: false,
                    payload: Some(Box::new(kind("no-entry")))
                },
            );
        }
        assert_eq!(
            descriptor_type_value("unknown", true),
            CanonicalValue::Variant {
                case: "other".into(),
                payload: Some(Box::new(CanonicalValue::Option(None))),
            }
        );
    }

    #[test]
    fn stat_and_set_times_round_trip_signed_and_unsigned_seconds() {
        // Windows SystemTime has a 100 ns resolution.
        let after = UNIX_EPOCH + Duration::new(13, 2_500);
        let before = UNIX_EPOCH - Duration::from_nanos(100);
        for (time, preview3, seconds, nanos) in [
            (after, false, CanonicalValue::U64(13), 2_500),
            (after, true, CanonicalValue::S64(13), 2_500),
            (before, true, CanonicalValue::S64(-1), 999_999_900),
        ] {
            let CanonicalValue::Option(Some(instant)) = system_time_option(Some(time), preview3)
            else {
                panic!("expected a timestamp");
            };
            assert_eq!(
                *instant,
                CanonicalValue::Record(vec![
                    ("seconds".into(), seconds),
                    ("nanoseconds".into(), CanonicalValue::U32(nanos)),
                ])
            );
            let input = CanonicalValue::Variant {
                case: "timestamp".into(),
                payload: Some(instant),
            };
            let Some(SystemTimeSpec::Absolute(value)) = timestamp_spec(&input).unwrap() else {
                panic!("expected an absolute timestamp");
            };
            assert_eq!(value, time);
        }
        assert_eq!(
            system_time_option(Some(before), false),
            CanonicalValue::Option(None)
        );
    }
}

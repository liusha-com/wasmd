use crate::{
    AuditEvent, Descriptor, DescriptorEntry, StdioKind, WasiCtx, WasiDirPerms, WasiFilePerms,
    WasiSocketPerms, safe_relative,
};
use cap_std::fs::{Dir, Metadata, OpenOptions};
use fs_set_times::{SetTimes, SystemTimeSpec};
use std::{
    ffi::OsStr,
    io::{Read, Seek, SeekFrom, Write},
    net::Shutdown,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use wasmd_runtime::{Caller, Extern, FunctionHandle, Linker, MemoryHandle, Trap, Value};
use wasmd_types::{FunctionType, NumberType, ValueType};

const MODULE: &str = "wasi_snapshot_preview1";
const SUCCESS: u16 = 0;
#[cfg(windows)]
const ERRNO_ACCES: u16 = 2;
const ERRNO_AGAIN: u16 = 6;
const ERRNO_BADF: u16 = 8;
const ERRNO_CONNABORTED: u16 = 13;
const ERRNO_CONNRESET: u16 = 15;
const ERRNO_EXIST: u16 = 20;
const ERRNO_FAULT: u16 = 21;
const ERRNO_FBIG: u16 = 22;
const ERRNO_INVAL: u16 = 28;
const ERRNO_IO: u16 = 29;
const ERRNO_ISDIR: u16 = 31;
const ERRNO_LOOP: u16 = 32;
const ERRNO_INTR: u16 = 27;
const ERRNO_NAMETOOLONG: u16 = 37;
const ERRNO_NOENT: u16 = 44;
const ERRNO_NOTDIR: u16 = 54;
const ERRNO_NOTEMPTY: u16 = 55;
const ERRNO_NOTCONN: u16 = 53;
const ERRNO_NOTSOCK: u16 = 57;
const ERRNO_NOTSUP: u16 = 58;
const ERRNO_PERM: u16 = 63;
const ERRNO_PIPE: u16 = 64;
const ERRNO_TIMEDOUT: u16 = 73;
const ERRNO_NOTCAPABLE: u16 = 76;

const FDFLAG_APPEND: u16 = 1 << 0;
const FDFLAG_DSYNC: u16 = 1 << 1;
const FDFLAG_NONBLOCK: u16 = 1 << 2;
const FDFLAG_RSYNC: u16 = 1 << 3;
const FDFLAG_SYNC: u16 = 1 << 4;
const FDFLAGS_ALL: u16 =
    FDFLAG_APPEND | FDFLAG_DSYNC | FDFLAG_NONBLOCK | FDFLAG_RSYNC | FDFLAG_SYNC;

const FSTFLAG_ATIM: u16 = 1 << 0;
const FSTFLAG_ATIM_NOW: u16 = 1 << 1;
const FSTFLAG_MTIM: u16 = 1 << 2;
const FSTFLAG_MTIM_NOW: u16 = 1 << 3;
const FSTFLAGS_ALL: u16 = FSTFLAG_ATIM | FSTFLAG_ATIM_NOW | FSTFLAG_MTIM | FSTFLAG_MTIM_NOW;
const LOOKUPFLAG_SYMLINK_FOLLOW: u32 = 1;

const RIGHT_FD_DATASYNC: u64 = 1 << 0;
const RIGHT_FD_READ: u64 = 1 << 1;
const RIGHT_FD_SEEK: u64 = 1 << 2;
const RIGHT_FD_FDSTAT_SET_FLAGS: u64 = 1 << 3;
const RIGHT_FD_SYNC: u64 = 1 << 4;
const RIGHT_FD_TELL: u64 = 1 << 5;
const RIGHT_FD_WRITE: u64 = 1 << 6;
const RIGHT_FD_ADVISE: u64 = 1 << 7;
const RIGHT_FD_ALLOCATE: u64 = 1 << 8;
const RIGHT_PATH_CREATE_DIRECTORY: u64 = 1 << 9;
const RIGHT_PATH_CREATE_FILE: u64 = 1 << 10;
const RIGHT_PATH_LINK_SOURCE: u64 = 1 << 11;
const RIGHT_PATH_LINK_TARGET: u64 = 1 << 12;
const RIGHT_PATH_OPEN: u64 = 1 << 13;
const RIGHT_FD_READDIR: u64 = 1 << 14;
const RIGHT_PATH_READLINK: u64 = 1 << 15;
const RIGHT_PATH_RENAME_SOURCE: u64 = 1 << 16;
const RIGHT_PATH_RENAME_TARGET: u64 = 1 << 17;
const RIGHT_PATH_FILESTAT_GET: u64 = 1 << 18;
const RIGHT_PATH_FILESTAT_SET_SIZE: u64 = 1 << 19;
const RIGHT_PATH_FILESTAT_SET_TIMES: u64 = 1 << 20;
const RIGHT_FD_FILESTAT_GET: u64 = 1 << 21;
const RIGHT_FD_FILESTAT_SET_SIZE: u64 = 1 << 22;
const RIGHT_FD_FILESTAT_SET_TIMES: u64 = 1 << 23;
const RIGHT_PATH_SYMLINK: u64 = 1 << 24;
const RIGHT_PATH_REMOVE_DIRECTORY: u64 = 1 << 25;
const RIGHT_PATH_UNLINK_FILE: u64 = 1 << 26;
const RIGHT_POLL_FD_READWRITE: u64 = 1 << 27;
const RIGHT_SOCK_SHUTDOWN: u64 = 1 << 28;
const RIGHT_SOCK_ACCEPT: u64 = 1 << 29;

pub(super) const fn socket_rights(permissions: WasiSocketPerms) -> u64 {
    let mut rights = RIGHT_POLL_FD_READWRITE | RIGHT_FD_FDSTAT_SET_FLAGS;
    if permissions.contains(WasiSocketPerms::RECEIVE) {
        rights |= RIGHT_FD_READ;
    }
    if permissions.contains(WasiSocketPerms::SEND) {
        rights |= RIGHT_FD_WRITE;
    }
    if permissions.contains(WasiSocketPerms::SHUTDOWN) {
        rights |= RIGHT_SOCK_SHUTDOWN;
    }
    if permissions.contains(WasiSocketPerms::ACCEPT) {
        rights |= RIGHT_SOCK_ACCEPT;
    }
    rights
}

pub(super) const fn stdio_read_rights() -> u64 {
    RIGHT_FD_READ | RIGHT_POLL_FD_READWRITE
}

pub(super) const fn stdio_write_rights() -> u64 {
    RIGHT_FD_WRITE | RIGHT_POLL_FD_READWRITE
}

pub(super) fn preopen_rights(dir_perms: WasiDirPerms, file_perms: WasiFilePerms) -> (u64, u64) {
    let mut base = 0;
    if dir_perms.contains(WasiDirPerms::READ) {
        base |= RIGHT_PATH_OPEN
            | RIGHT_FD_READDIR
            | RIGHT_PATH_READLINK
            | RIGHT_PATH_LINK_SOURCE
            | RIGHT_PATH_FILESTAT_GET
            | RIGHT_FD_FILESTAT_GET;
    }
    if dir_perms.contains(WasiDirPerms::MUTATE) {
        base |= RIGHT_FD_FDSTAT_SET_FLAGS
            | RIGHT_FD_SYNC
            | RIGHT_FD_ADVISE
            | RIGHT_PATH_CREATE_DIRECTORY
            | RIGHT_PATH_CREATE_FILE
            | RIGHT_PATH_LINK_SOURCE
            | RIGHT_PATH_LINK_TARGET
            | RIGHT_PATH_OPEN
            | RIGHT_PATH_RENAME_SOURCE
            | RIGHT_PATH_RENAME_TARGET
            | RIGHT_PATH_FILESTAT_GET
            | RIGHT_PATH_FILESTAT_SET_SIZE
            | RIGHT_PATH_FILESTAT_SET_TIMES
            | RIGHT_FD_FILESTAT_GET
            | RIGHT_FD_FILESTAT_SET_TIMES
            | RIGHT_PATH_SYMLINK
            | RIGHT_PATH_REMOVE_DIRECTORY
            | RIGHT_PATH_UNLINK_FILE;
    }
    let mut inheriting = base;
    if file_perms.contains(WasiFilePerms::READ) {
        inheriting |= RIGHT_FD_READ
            | RIGHT_FD_SEEK
            | RIGHT_FD_TELL
            | RIGHT_FD_ADVISE
            | RIGHT_FD_FILESTAT_GET
            | RIGHT_POLL_FD_READWRITE;
    }
    if file_perms.contains(WasiFilePerms::WRITE) {
        inheriting |= RIGHT_FD_DATASYNC
            | RIGHT_FD_SEEK
            | RIGHT_FD_FDSTAT_SET_FLAGS
            | RIGHT_FD_SYNC
            | RIGHT_FD_TELL
            | RIGHT_FD_WRITE
            | RIGHT_FD_ADVISE
            | RIGHT_FD_ALLOCATE
            | RIGHT_FD_FILESTAT_GET
            | RIGHT_FD_FILESTAT_SET_SIZE
            | RIGHT_FD_FILESTAT_SET_TIMES
            | RIGHT_POLL_FD_READWRITE;
    }
    (base, inheriting)
}

const I32: ValueType = ValueType::Number(NumberType::I32);
const I64: ValueType = ValueType::Number(NumberType::I64);

#[allow(clippy::too_many_lines)]
pub(super) fn add_to_linker(linker: &mut Linker, context: &Arc<WasiCtx>) {
    let context = Arc::clone(context);
    define_errno(
        linker,
        &context,
        "args_sizes_get",
        &[I32, I32],
        args_sizes_get,
    );
    define_errno(linker, &context, "args_get", &[I32, I32], args_get);
    define_errno(
        linker,
        &context,
        "environ_sizes_get",
        &[I32, I32],
        environ_sizes_get,
    );
    define_errno(linker, &context, "environ_get", &[I32, I32], environ_get);
    define_errno(
        linker,
        &context,
        "clock_res_get",
        &[I32, I32],
        clock_res_get,
    );
    define_errno(
        linker,
        &context,
        "clock_time_get",
        &[I32, I64, I32],
        clock_time_get,
    );
    define_errno(linker, &context, "random_get", &[I32, I32], random_get);
    define_errno(
        linker,
        &context,
        "fd_write",
        &[I32, I32, I32, I32],
        fd_write,
    );
    define_errno(linker, &context, "fd_read", &[I32, I32, I32, I32], fd_read);
    define_errno(
        linker,
        &context,
        "fd_pread",
        &[I32, I32, I32, I64, I32],
        fd_pread,
    );
    define_errno(
        linker,
        &context,
        "fd_pwrite",
        &[I32, I32, I32, I64, I32],
        fd_pwrite,
    );
    define_errno(linker, &context, "fd_close", &[I32], fd_close);
    define_errno(linker, &context, "fd_datasync", &[I32], fd_datasync);
    define_errno(
        linker,
        &context,
        "fd_advise",
        &[I32, I64, I64, I32],
        fd_advise,
    );
    define_errno(
        linker,
        &context,
        "fd_allocate",
        &[I32, I64, I64],
        fd_allocate,
    );
    define_errno(linker, &context, "fd_seek", &[I32, I64, I32, I32], fd_seek);
    define_errno(linker, &context, "fd_tell", &[I32, I32], fd_tell);
    define_errno(linker, &context, "fd_sync", &[I32], fd_sync);
    define_errno(
        linker,
        &context,
        "fd_fdstat_get",
        &[I32, I32],
        fd_fdstat_get,
    );
    define_errno(
        linker,
        &context,
        "fd_fdstat_set_rights",
        &[I32, I64, I64],
        fd_fdstat_set_rights,
    );
    define_errno(
        linker,
        &context,
        "fd_fdstat_set_flags",
        &[I32, I32],
        fd_fdstat_set_flags,
    );
    define_errno(
        linker,
        &context,
        "fd_filestat_get",
        &[I32, I32],
        fd_filestat_get,
    );
    define_errno(
        linker,
        &context,
        "fd_filestat_set_size",
        &[I32, I64],
        fd_filestat_set_size,
    );
    define_errno(
        linker,
        &context,
        "fd_filestat_set_times",
        &[I32, I64, I64, I32],
        fd_filestat_set_times,
    );
    define_errno(
        linker,
        &context,
        "fd_readdir",
        &[I32, I32, I32, I64, I32],
        fd_readdir,
    );
    define_errno(linker, &context, "fd_renumber", &[I32, I32], fd_renumber);
    define_errno(
        linker,
        &context,
        "fd_prestat_get",
        &[I32, I32],
        fd_prestat_get,
    );
    define_errno(
        linker,
        &context,
        "fd_prestat_dir_name",
        &[I32, I32, I32],
        fd_prestat_dir_name,
    );
    define_errno(
        linker,
        &context,
        "path_open",
        &[I32, I32, I32, I32, I32, I64, I64, I32, I32],
        path_open,
    );
    define_errno(
        linker,
        &context,
        "path_create_directory",
        &[I32, I32, I32],
        path_create_directory,
    );
    define_errno(
        linker,
        &context,
        "path_remove_directory",
        &[I32, I32, I32],
        path_remove_directory,
    );
    define_errno(
        linker,
        &context,
        "path_unlink_file",
        &[I32, I32, I32],
        path_unlink_file,
    );
    define_errno(
        linker,
        &context,
        "path_rename",
        &[I32, I32, I32, I32, I32, I32],
        path_rename,
    );
    define_errno(
        linker,
        &context,
        "path_filestat_get",
        &[I32, I32, I32, I32, I32],
        path_filestat_get,
    );
    define_errno(
        linker,
        &context,
        "path_filestat_set_times",
        &[I32, I32, I32, I32, I64, I64, I32],
        path_filestat_set_times,
    );
    define_errno(
        linker,
        &context,
        "path_link",
        &[I32, I32, I32, I32, I32, I32, I32],
        path_link,
    );
    define_errno(
        linker,
        &context,
        "path_readlink",
        &[I32, I32, I32, I32, I32, I32],
        path_readlink,
    );
    define_errno(
        linker,
        &context,
        "path_symlink",
        &[I32, I32, I32, I32, I32],
        path_symlink,
    );
    define_errno(
        linker,
        &context,
        "poll_oneoff",
        &[I32, I32, I32, I32],
        poll_oneoff,
    );
    define_errno(
        linker,
        &context,
        "sock_accept",
        &[I32, I32, I32],
        sock_accept,
    );
    define_errno(
        linker,
        &context,
        "sock_recv",
        &[I32, I32, I32, I32, I32, I32],
        sock_recv,
    );
    define_errno(
        linker,
        &context,
        "sock_send",
        &[I32, I32, I32, I32, I32],
        sock_send,
    );
    define_errno(
        linker,
        &context,
        "sock_shutdown",
        &[I32, I32],
        sock_shutdown,
    );
    define_errno(linker, &context, "sched_yield", &[], |_, _, _| SUCCESS);
    let signal_context = context.clone();
    let function = FunctionHandle::host_with_caller(
        FunctionType {
            parameters: vec![I32],
            results: vec![I32],
        },
        move |_, arguments| {
            let signal = i32_arg(arguments, 0);
            if signal == 0 || signal > 30 {
                audit(&signal_context, "proc_raise", None, ERRNO_INVAL);
                return Ok(vec![Value::I32(u32::from(ERRNO_INVAL))]);
            }
            if matches!(signal, 13 | 16 | 17 | 22 | 27) {
                audit(&signal_context, "proc_raise", None, SUCCESS);
                return Ok(vec![Value::I32(u32::from(SUCCESS))]);
            }
            audit(&signal_context, "proc_raise", None, SUCCESS);
            Err(Trap::ProcessSignal(u8::try_from(signal).unwrap_or(u8::MAX)))
        },
    );
    linker.define(MODULE, "proc_raise", Extern::Function(function));
    let function = FunctionHandle::host_with_caller(
        FunctionType {
            parameters: vec![I32],
            results: Vec::new(),
        },
        |_, arguments| Err(Trap::ProcessExit(i32_arg(arguments, 0))),
    );
    linker.define(MODULE, "proc_exit", Extern::Function(function));
}

fn define_errno(
    linker: &mut Linker,
    context: &Arc<WasiCtx>,
    name: &'static str,
    parameters: &[ValueType],
    callback: fn(&WasiCtx, &Caller, &[Value]) -> u16,
) {
    let context = context.clone();
    let function = FunctionHandle::host_with_caller(
        FunctionType {
            parameters: parameters.to_vec(),
            results: vec![I32],
        },
        move |caller, arguments| {
            Ok(vec![Value::I32(u32::from(callback(
                &context, caller, arguments,
            )))])
        },
    );
    linker.define(MODULE, name, Extern::Function(function));
}

fn memory(caller: &Caller) -> Result<MemoryHandle, u16> {
    caller.memory(0).ok_or(ERRNO_FAULT)
}
fn i32_arg(arguments: &[Value], index: usize) -> u32 {
    match arguments.get(index) {
        Some(Value::I32(value)) => *value,
        _ => 0,
    }
}
fn i64_arg(arguments: &[Value], index: usize) -> u64 {
    match arguments.get(index) {
        Some(Value::I64(value)) => *value,
        _ => 0,
    }
}
fn offset(value: u32) -> Result<usize, u16> {
    usize::try_from(value).map_err(|_| ERRNO_FAULT)
}

fn read_bytes(
    memory: &MemoryHandle,
    pointer: u32,
    length: u32,
    limit: usize,
) -> Result<Vec<u8>, u16> {
    let length = usize::try_from(length).map_err(|_| ERRNO_FAULT)?;
    if length > limit {
        return Err(ERRNO_NAMETOOLONG);
    }
    let mut bytes = vec![0; length];
    memory
        .read(offset(pointer)?, &mut bytes)
        .map_err(|_| ERRNO_FAULT)?;
    Ok(bytes)
}

fn write_bytes(memory: &MemoryHandle, pointer: u32, bytes: &[u8]) -> Result<(), u16> {
    memory
        .write(offset(pointer)?, bytes)
        .map_err(|_| ERRNO_FAULT)
}
fn write_u32(memory: &MemoryHandle, pointer: u32, value: u32) -> Result<(), u16> {
    write_bytes(memory, pointer, &value.to_le_bytes())
}
fn write_u64(memory: &MemoryHandle, pointer: u32, value: u64) -> Result<(), u16> {
    write_bytes(memory, pointer, &value.to_le_bytes())
}

fn vector_sizes(values: &[Vec<u8>]) -> Result<(u32, u32), u16> {
    let count = u32::try_from(values.len()).map_err(|_| ERRNO_INVAL)?;
    let bytes = values
        .iter()
        .try_fold(0_u32, |total, value| {
            total.checked_add(u32::try_from(value.len()).ok()?.checked_add(1)?)
        })
        .ok_or(ERRNO_INVAL)?;
    Ok((count, bytes))
}

fn write_vector(
    memory: &MemoryHandle,
    pointers: u32,
    buffer: u32,
    values: &[Vec<u8>],
) -> Result<(), u16> {
    let mut cursor = buffer;
    for (index, value) in values.iter().enumerate() {
        let pointer = pointers
            .checked_add(
                u32::try_from(index)
                    .map_err(|_| ERRNO_FAULT)?
                    .checked_mul(4)
                    .ok_or(ERRNO_FAULT)?,
            )
            .ok_or(ERRNO_FAULT)?;
        write_u32(memory, pointer, cursor)?;
        write_bytes(memory, cursor, value)?;
        cursor = cursor
            .checked_add(u32::try_from(value.len()).map_err(|_| ERRNO_FAULT)?)
            .ok_or(ERRNO_FAULT)?;
        write_bytes(memory, cursor, &[0])?;
        cursor = cursor.checked_add(1).ok_or(ERRNO_FAULT)?;
    }
    Ok(())
}

fn args_sizes_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    vector_sizes_get(&context.arguments, caller, arguments)
}
fn environ_sizes_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    vector_sizes_get(&context.environment, caller, arguments)
}
fn vector_sizes_get(values: &[Vec<u8>], caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let memory = memory(caller)?;
        let (count, bytes) = vector_sizes(values)?;
        write_u32(&memory, i32_arg(arguments, 0), count)?;
        write_u32(&memory, i32_arg(arguments, 1), bytes)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}
fn args_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    vector_get(&context.arguments, caller, arguments)
}
fn environ_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    vector_get(&context.environment, caller, arguments)
}
fn vector_get(values: &[Vec<u8>], caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        write_vector(
            &memory(caller)?,
            i32_arg(arguments, 0),
            i32_arg(arguments, 1),
            values,
        )
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn clock_res_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        clock_now_nanos(context, i32_arg(arguments, 0))?;
        write_u64(&memory(caller)?, i32_arg(arguments, 1), 1)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn clock_time_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let nanos = clock_now_nanos(context, i32_arg(arguments, 0))?;
        write_u64(&memory(caller)?, i32_arg(arguments, 2), nanos)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn clock_now_nanos(context: &WasiCtx, clock_id: u32) -> Result<u64, u16> {
    if !matches!(clock_id, 0 | 1) {
        return if matches!(clock_id, 2 | 3) {
            Err(ERRNO_NOTSUP)
        } else {
            Err(ERRNO_INVAL)
        };
    }
    if let Some(nanos) = context.deterministic_clock_nanos {
        return Ok(nanos);
    }
    let nanos = if clock_id == 0 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ERRNO_IO)?
            .as_nanos()
    } else {
        context.monotonic_origin.elapsed().as_nanos()
    };
    Ok(u64::try_from(nanos).unwrap_or(u64::MAX))
}

fn random_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let memory = memory(caller)?;
        let length = usize::try_from(i32_arg(arguments, 1)).map_err(|_| ERRNO_FAULT)?;
        if length > context.limits.max_io_bytes {
            return Err(ERRNO_INVAL);
        }
        let mut bytes = vec![0; length];
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        if let Some(seed) = &mut state.deterministic_rng {
            for byte in &mut bytes {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                *byte = seed.to_le_bytes()[0];
            }
        } else {
            getrandom::fill(&mut bytes).map_err(|_| ERRNO_IO)?;
        }
        drop(state);
        write_bytes(&memory, i32_arg(arguments, 0), &bytes)
    })();
    audit(
        context,
        "random_get",
        None,
        result.as_ref().err().copied().unwrap_or(SUCCESS),
    );
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn read_iovecs(
    memory: &MemoryHandle,
    pointer: u32,
    count: u32,
    limit: usize,
) -> Result<Vec<(u32, u32)>, u16> {
    let count = usize::try_from(count).map_err(|_| ERRNO_FAULT)?;
    if count > limit {
        return Err(ERRNO_INVAL);
    }
    let mut result = Vec::with_capacity(count);
    for index in 0..count {
        let location = pointer
            .checked_add(
                u32::try_from(index)
                    .map_err(|_| ERRNO_FAULT)?
                    .checked_mul(8)
                    .ok_or(ERRNO_FAULT)?,
            )
            .ok_or(ERRNO_FAULT)?;
        let bytes = read_bytes(memory, location, 8, 8)?;
        result.push((
            u32::from_le_bytes(bytes[0..4].try_into().map_err(|_| ERRNO_FAULT)?),
            u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| ERRNO_FAULT)?),
        ));
    }
    Ok(result)
}

fn fd_write(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        let mut total = 0_usize;
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let entry = state.descriptors.get(&fd).ok_or(ERRNO_BADF)?;
        if entry.rights_base & RIGHT_FD_WRITE == 0 {
            return Err(ERRNO_NOTCAPABLE);
        }
        for (pointer, length) in iovecs {
            let bytes = read_bytes(
                &memory,
                pointer,
                length,
                context.limits.max_io_bytes.saturating_sub(total),
            )?;
            total = total.checked_add(bytes.len()).ok_or(ERRNO_INVAL)?;
            let output = if let Some(entry) = state.descriptors.get_mut(&fd) {
                if entry.rights_base & RIGHT_FD_WRITE == 0 {
                    return Err(ERRNO_NOTCAPABLE);
                }
                match &mut entry.resource {
                    Descriptor::File(file) => {
                        if entry.fd_flags & FDFLAG_APPEND != 0 {
                            file.seek(SeekFrom::End(0)).map_err(io_errno)?;
                        }
                        file.write_all(&bytes).map_err(io_errno)?;
                        sync_after_write(file, entry.fd_flags).map_err(io_errno)?;
                        None
                    }
                    Descriptor::Stdio(StdioKind::Stdout) => Some(false),
                    Descriptor::Stdio(StdioKind::Stderr) => Some(true),
                    _ => return Err(ERRNO_BADF),
                }
            } else {
                return Err(ERRNO_BADF);
            };
            match output {
                Some(false) if context.inherit_output => {
                    let mut out = std::io::stdout().lock();
                    out.write_all(&bytes)
                        .and_then(|()| out.flush())
                        .map_err(io_errno)?;
                }
                Some(true) if context.inherit_output => {
                    std::io::stderr()
                        .lock()
                        .write_all(&bytes)
                        .map_err(io_errno)?;
                }
                Some(false) => state.stdout.extend_from_slice(&bytes),
                Some(true) => state.stderr.extend_from_slice(&bytes),
                None => {}
            }
        }
        drop(state);
        write_u32(
            &memory,
            i32_arg(arguments, 3),
            u32::try_from(total).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "fd_write", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_read(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        let mut total = 0_usize;
        for (pointer, length) in iovecs {
            let length = usize::try_from(length)
                .map_err(|_| ERRNO_INVAL)?
                .min(context.limits.max_io_bytes.saturating_sub(total));
            let mut bytes = vec![0; length];
            let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let read = if let Some(entry) = state.descriptors.get_mut(&fd) {
                if entry.rights_base & RIGHT_FD_READ == 0 {
                    return Err(ERRNO_NOTCAPABLE);
                }
                match &mut entry.resource {
                    Descriptor::File(file) => file.read(&mut bytes).map_err(io_errno)?,
                    Descriptor::Stdio(StdioKind::Stdin) => 0,
                    _ => return Err(ERRNO_BADF),
                }
            } else {
                return Err(ERRNO_BADF);
            };
            drop(state);
            write_bytes(&memory, pointer, &bytes[..read])?;
            total += read;
            if read < length {
                break;
            }
        }
        write_u32(
            &memory,
            i32_arg(arguments, 3),
            u32::try_from(total).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "fd_read", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_pread(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let entry = state
            .descriptors
            .get_mut(&i32_arg(arguments, 0))
            .ok_or(ERRNO_BADF)?;
        let required = RIGHT_FD_READ | RIGHT_FD_SEEK;
        if entry.rights_base & required != required {
            return Err(ERRNO_NOTCAPABLE);
        }
        let Descriptor::File(file) = &mut entry.resource else {
            return Err(ERRNO_BADF);
        };
        let original = file.stream_position().map_err(io_errno)?;
        file.seek(SeekFrom::Start(i64_arg(arguments, 3)))
            .map_err(io_errno)?;
        let operation: Result<usize, u16> = (|| {
            let mut total = 0_usize;
            for (pointer, length) in iovecs {
                let length = usize::try_from(length)
                    .map_err(|_| ERRNO_INVAL)?
                    .min(context.limits.max_io_bytes.saturating_sub(total));
                let mut bytes = vec![0; length];
                let read = file.read(&mut bytes).map_err(io_errno)?;
                write_bytes(&memory, pointer, &bytes[..read])?;
                total = total.checked_add(read).ok_or(ERRNO_INVAL)?;
                if read < length {
                    break;
                }
            }
            Ok(total)
        })();
        let restored = file.seek(SeekFrom::Start(original)).map_err(io_errno);
        let total = operation?;
        restored?;
        write_u32(
            &memory,
            i32_arg(arguments, 4),
            u32::try_from(total).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_pwrite(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        let mut total = 0_usize;
        let mut buffers = Vec::with_capacity(iovecs.len());
        for (pointer, length) in iovecs {
            let bytes = read_bytes(
                &memory,
                pointer,
                length,
                context.limits.max_io_bytes.saturating_sub(total),
            )?;
            total = total.checked_add(bytes.len()).ok_or(ERRNO_INVAL)?;
            buffers.push(bytes);
        }
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let entry = state
            .descriptors
            .get_mut(&i32_arg(arguments, 0))
            .ok_or(ERRNO_BADF)?;
        let required = RIGHT_FD_WRITE | RIGHT_FD_SEEK;
        if entry.rights_base & required != required {
            return Err(ERRNO_NOTCAPABLE);
        }
        let Descriptor::File(file) = &mut entry.resource else {
            return Err(ERRNO_BADF);
        };
        let original = file.stream_position().map_err(io_errno)?;
        file.seek(SeekFrom::Start(i64_arg(arguments, 3)))
            .map_err(io_errno)?;
        let operation = buffers
            .iter()
            .try_for_each(|bytes| file.write_all(bytes).map_err(io_errno));
        let restored = file.seek(SeekFrom::Start(original)).map_err(io_errno);
        operation?;
        restored?;
        sync_after_write(file, entry.fd_flags).map_err(io_errno)?;
        write_u32(
            &memory,
            i32_arg(arguments, 4),
            u32::try_from(total).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_close(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(|mut state| match state.descriptors.get(&fd) {
            Some(_) => {
                state.descriptors.remove(&fd);
                Ok(())
            }
            None => Err(ERRNO_BADF),
        });
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_renumber(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let from = i32_arg(arguments, 0);
    let to = i32_arg(arguments, 1);
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(|mut state| {
            if from == to {
                return state
                    .descriptors
                    .contains_key(&from)
                    .then_some(())
                    .ok_or(ERRNO_BADF);
            }
            if !state.descriptors.contains_key(&to) {
                return Err(ERRNO_BADF);
            }
            let descriptor = state.descriptors.remove(&from).ok_or(ERRNO_BADF)?;
            state.descriptors.insert(to, descriptor);
            Ok(())
        });
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_seek(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let fd = i32_arg(arguments, 0);
        let raw = i64_arg(arguments, 1);
        let signed = i64::from_le_bytes(raw.to_le_bytes());
        let seek = match i32_arg(arguments, 2) {
            0 if signed < 0 => return Err(ERRNO_INVAL),
            0 => SeekFrom::Start(raw),
            1 => SeekFrom::Current(signed),
            2 => SeekFrom::End(signed),
            _ => return Err(ERRNO_INVAL),
        };
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let position = match state.descriptors.get_mut(&fd) {
            Some(entry) if entry.rights_base & RIGHT_FD_SEEK == 0 => {
                return Err(ERRNO_NOTCAPABLE);
            }
            Some(DescriptorEntry {
                resource: Descriptor::File(file),
                ..
            }) => file.seek(seek).map_err(io_errno)?,
            _ => return Err(ERRNO_BADF),
        };
        drop(state);
        write_u64(&memory(caller)?, i32_arg(arguments, 3), position)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}
fn fd_tell(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let position = match state.descriptors.get_mut(&i32_arg(arguments, 0)) {
            Some(entry) if entry.rights_base & RIGHT_FD_TELL == 0 => {
                return Err(ERRNO_NOTCAPABLE);
            }
            Some(DescriptorEntry {
                resource: Descriptor::File(file),
                ..
            }) => file.stream_position().map_err(io_errno)?,
            _ => return Err(ERRNO_BADF),
        };
        drop(state);
        write_u64(&memory(caller)?, i32_arg(arguments, 1), position)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}
fn fd_sync(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(
            |mut state| match state.descriptors.get_mut(&i32_arg(arguments, 0)) {
                Some(entry) if entry.rights_base & RIGHT_FD_SYNC == 0 => Err(ERRNO_NOTCAPABLE),
                Some(DescriptorEntry {
                    resource: Descriptor::File(file),
                    ..
                }) => file.sync_all().map_err(io_errno),
                _ => Err(ERRNO_BADF),
            },
        )
        .map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_datasync(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(
            |state| match state.descriptors.get(&i32_arg(arguments, 0)) {
                Some(entry) if entry.rights_base & RIGHT_FD_DATASYNC == 0 => Err(ERRNO_NOTCAPABLE),
                Some(DescriptorEntry {
                    resource: Descriptor::File(file),
                    ..
                }) => file.sync_data().map_err(io_errno),
                _ => Err(ERRNO_BADF),
            },
        )
        .map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_advise(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    if i32_arg(arguments, 3) > 5 {
        return ERRNO_INVAL;
    }
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(
            |state| match state.descriptors.get(&i32_arg(arguments, 0)) {
                Some(entry) if entry.rights_base & RIGHT_FD_ADVISE == 0 => Err(ERRNO_NOTCAPABLE),
                Some(DescriptorEntry {
                    resource: Descriptor::File(_),
                    ..
                }) => Ok(()),
                _ => Err(ERRNO_BADF),
            },
        );
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_allocate(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let end = i64_arg(arguments, 1)
            .checked_add(i64_arg(arguments, 2))
            .ok_or(ERRNO_FBIG)?;
        let state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let entry = state
            .descriptors
            .get(&i32_arg(arguments, 0))
            .ok_or(ERRNO_BADF)?;
        if entry.rights_base & RIGHT_FD_ALLOCATE == 0 {
            return Err(ERRNO_NOTCAPABLE);
        }
        let Descriptor::File(file) = &entry.resource else {
            return Err(ERRNO_BADF);
        };
        let standard_file = file.try_clone().map_err(io_errno)?.into_std();
        fs4::FileExt::allocate(&standard_file, end).map_err(io_errno)?;
        if standard_file.metadata().map_err(io_errno)?.len() < end {
            standard_file.set_len(end).map_err(io_errno)?;
        }
        Ok(())
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn sync_after_write(file: &cap_std::fs::File, flags: u16) -> std::io::Result<()> {
    if flags & (FDFLAG_SYNC | FDFLAG_RSYNC) != 0 {
        file.sync_all()
    } else if flags & FDFLAG_DSYNC != 0 {
        file.sync_data()
    } else {
        Ok(())
    }
}

fn fd_fdstat_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let descriptor_stat = {
        let Ok(state) = context.state.lock() else {
            return ERRNO_IO;
        };
        state.descriptors.get(&fd).map(|entry| {
            let filetype = match entry.resource {
                Descriptor::Stdio(_) => 2,
                Descriptor::Preopen { .. } | Descriptor::Directory { .. } => 3,
                Descriptor::File(_) => 4,
                Descriptor::TcpListener(_) | Descriptor::TcpStream(_) => 6,
            };
            (
                filetype,
                entry.fd_flags,
                entry.rights_base,
                entry.rights_inheriting,
            )
        })
    };
    let Some((filetype, flags, rights_base, rights_inheriting)) = descriptor_stat else {
        return ERRNO_BADF;
    };
    let mut stat = [0_u8; 24];
    stat[0] = filetype;
    stat[2..4].copy_from_slice(&flags.to_le_bytes());
    stat[8..16].copy_from_slice(&rights_base.to_le_bytes());
    stat[16..24].copy_from_slice(&rights_inheriting.to_le_bytes());
    write_bytes(
        &match memory(caller) {
            Ok(memory) => memory,
            Err(errno) => return errno,
        },
        i32_arg(arguments, 1),
        &stat,
    )
    .map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_fdstat_set_rights(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(|mut state| {
            let entry = state
                .descriptors
                .get_mut(&i32_arg(arguments, 0))
                .ok_or(ERRNO_BADF)?;
            let rights_base = i64_arg(arguments, 1);
            let rights_inheriting = i64_arg(arguments, 2);
            if rights_base & !entry.rights_base != 0
                || rights_inheriting & !entry.rights_inheriting != 0
            {
                return Err(ERRNO_NOTCAPABLE);
            }
            entry.rights_base = rights_base;
            entry.rights_inheriting = rights_inheriting;
            Ok(())
        });
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_fdstat_set_flags(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let Ok(flags) = u16::try_from(i32_arg(arguments, 1)) else {
        return ERRNO_INVAL;
    };
    if flags & !FDFLAGS_ALL != 0 {
        return ERRNO_INVAL;
    }
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(|mut state| {
            let entry = state
                .descriptors
                .get_mut(&i32_arg(arguments, 0))
                .ok_or(ERRNO_BADF)?;
            if entry.rights_base & RIGHT_FD_FDSTAT_SET_FLAGS == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            match &entry.resource {
                Descriptor::TcpListener(listener) => listener
                    .set_nonblocking(flags & FDFLAG_NONBLOCK != 0)
                    .map_err(socket_errno)?,
                Descriptor::TcpStream(stream) => stream
                    .set_nonblocking(flags & FDFLAG_NONBLOCK != 0)
                    .map_err(socket_errno)?,
                _ => {}
            }
            entry.fd_flags = flags;
            Ok(())
        });
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_filestat_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let metadata = {
        let Ok(state) = context.state.lock() else {
            return ERRNO_IO;
        };
        match state.descriptors.get(&fd) {
            Some(entry) if entry.rights_base & RIGHT_FD_FILESTAT_GET == 0 => Err(ERRNO_NOTCAPABLE),
            Some(DescriptorEntry {
                resource: Descriptor::File(file),
                ..
            }) => file.metadata().map_err(io_errno),
            Some(DescriptorEntry {
                resource:
                    Descriptor::Preopen { directory, .. } | Descriptor::Directory { directory },
                ..
            }) => directory.dir_metadata().map_err(io_errno),
            Some(DescriptorEntry {
                resource:
                    Descriptor::Stdio(_) | Descriptor::TcpListener(_) | Descriptor::TcpStream(_),
                ..
            }) => Err(ERRNO_BADF),
            None => return ERRNO_BADF,
        }
    };
    metadata
        .and_then(|metadata| write_filestat(&memory(caller)?, i32_arg(arguments, 1), &metadata))
        .map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_filestat_set_size(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let result = context
        .state
        .lock()
        .map_err(|_| ERRNO_IO)
        .and_then(|state| {
            let entry = state
                .descriptors
                .get(&i32_arg(arguments, 0))
                .ok_or(ERRNO_BADF)?;
            if entry.rights_base & RIGHT_FD_FILESTAT_SET_SIZE == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            match &entry.resource {
                Descriptor::File(file) => file.set_len(i64_arg(arguments, 1)).map_err(io_errno),
                _ => Err(ERRNO_BADF),
            }
        });
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn fd_filestat_set_times(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let flags = u16::try_from(i32_arg(arguments, 3)).map_err(|_| ERRNO_INVAL)?;
        let (atime, mtime) = timestamp_specs(i64_arg(arguments, 1), i64_arg(arguments, 2), flags)?;
        let state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let entry = state
            .descriptors
            .get(&i32_arg(arguments, 0))
            .ok_or(ERRNO_BADF)?;
        if entry.rights_base & RIGHT_FD_FILESTAT_SET_TIMES == 0 {
            return Err(ERRNO_NOTCAPABLE);
        }
        match &entry.resource {
            Descriptor::File(file) => file.set_times(atime, mtime).map_err(io_errno),
            Descriptor::Preopen { directory, .. } | Descriptor::Directory { directory } => {
                directory.set_times(atime, mtime).map_err(io_errno)
            }
            Descriptor::Stdio(_) | Descriptor::TcpListener(_) | Descriptor::TcpStream(_) => {
                Err(ERRNO_BADF)
            }
        }
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn timestamp_specs(
    atime_nanos: u64,
    mtime_nanos: u64,
    flags: u16,
) -> Result<(Option<SystemTimeSpec>, Option<SystemTimeSpec>), u16> {
    if flags & !FSTFLAGS_ALL != 0
        || flags & (FSTFLAG_ATIM | FSTFLAG_ATIM_NOW) == (FSTFLAG_ATIM | FSTFLAG_ATIM_NOW)
        || flags & (FSTFLAG_MTIM | FSTFLAG_MTIM_NOW) == (FSTFLAG_MTIM | FSTFLAG_MTIM_NOW)
    {
        return Err(ERRNO_INVAL);
    }
    let atime = timestamp_spec(atime_nanos, flags, FSTFLAG_ATIM, FSTFLAG_ATIM_NOW)?;
    let mtime = timestamp_spec(mtime_nanos, flags, FSTFLAG_MTIM, FSTFLAG_MTIM_NOW)?;
    Ok((atime, mtime))
}

fn timestamp_spec(
    nanos: u64,
    flags: u16,
    explicit: u16,
    now: u16,
) -> Result<Option<SystemTimeSpec>, u16> {
    if flags & now != 0 {
        Ok(Some(SystemTimeSpec::SymbolicNow))
    } else if flags & explicit != 0 {
        let time = UNIX_EPOCH
            .checked_add(std::time::Duration::from_nanos(nanos))
            .ok_or(ERRNO_INVAL)?;
        Ok(Some(SystemTimeSpec::Absolute(time)))
    } else {
        Ok(None)
    }
}

fn fd_readdir(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let buffer_length = usize::try_from(i32_arg(arguments, 2)).map_err(|_| ERRNO_INVAL)?;
        if buffer_length > context.limits.max_io_bytes {
            return Err(ERRNO_INVAL);
        }
        let cookie = usize::try_from(i64_arg(arguments, 3)).map_err(|_| ERRNO_INVAL)?;
        let mut entries = {
            let state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let entry = state
                .descriptors
                .get(&i32_arg(arguments, 0))
                .ok_or(ERRNO_BADF)?;
            if entry.rights_base & RIGHT_FD_READDIR == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            let (Descriptor::Preopen { directory, .. } | Descriptor::Directory { directory }) =
                &entry.resource
            else {
                return Err(ERRNO_BADF);
            };
            let dot_inode = metadata_identity(&directory.dir_metadata().map_err(io_errno)?);
            let mut entries = directory
                .entries()
                .map_err(io_errno)?
                .map(|entry| {
                    let entry = entry.map_err(io_errno)?;
                    let host_name = entry.file_name();
                    let name = guest_filename_bytes(&host_name);
                    let file_type = entry.file_type().map_err(io_errno)?;
                    let metadata = if file_type.is_dir() {
                        directory
                            .open_dir(&host_name)
                            .and_then(|child| child.dir_metadata())
                    } else if file_type.is_file() {
                        directory.open(&host_name).and_then(|file| file.metadata())
                    } else {
                        entry.metadata()
                    }
                    .map_err(io_errno)?;
                    let inode = metadata_identity(&metadata);
                    Ok((name, dirent_file_type(file_type), inode))
                })
                .collect::<Result<Vec<_>, u16>>()?;
            entries.push((b".".to_vec(), 3, dot_inode));
            entries.push((b"..".to_vec(), 3, 0));
            entries
        };
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        let mut buffer = Vec::with_capacity(buffer_length);
        for (index, (name, file_type, inode)) in entries.into_iter().enumerate().skip(cookie) {
            let next = u64::try_from(index + 1).map_err(|_| ERRNO_INVAL)?;
            let mut dirent = [0_u8; 24];
            dirent[0..8].copy_from_slice(&next.to_le_bytes());
            dirent[8..16].copy_from_slice(&inode.to_le_bytes());
            dirent[16..20].copy_from_slice(
                &u32::try_from(name.len())
                    .map_err(|_| ERRNO_NAMETOOLONG)?
                    .to_le_bytes(),
            );
            dirent[20] = file_type;
            for bytes in [&dirent[..], &name] {
                let remaining = buffer_length.saturating_sub(buffer.len());
                buffer.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                if buffer.len() == buffer_length {
                    break;
                }
            }
            if buffer.len() == buffer_length {
                break;
            }
        }
        let memory = memory(caller)?;
        write_bytes(&memory, i32_arg(arguments, 1), &buffer)?;
        write_u32(
            &memory,
            i32_arg(arguments, 4),
            u32::try_from(buffer.len()).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn dirent_file_type(file_type: cap_std::fs::FileType) -> u8 {
    if file_type.is_dir() {
        3
    } else if file_type.is_file() {
        4
    } else if file_type.is_symlink() {
        7
    } else {
        0
    }
}

#[cfg(unix)]
fn guest_filename_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;

    name.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn guest_filename_bytes(name: &OsStr) -> Vec<u8> {
    name.to_string_lossy().into_owned().into_bytes()
}

fn fd_prestat_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let guest = {
        let Ok(state) = context.state.lock() else {
            return ERRNO_IO;
        };
        match state.descriptors.get(&i32_arg(arguments, 0)) {
            Some(DescriptorEntry {
                resource: Descriptor::Preopen { guest, .. },
                ..
            }) => guest.clone(),
            _ => return ERRNO_BADF,
        }
    };
    let mut bytes = [0_u8; 8];
    bytes[4..8].copy_from_slice(&u32::try_from(guest.len()).unwrap_or(u32::MAX).to_le_bytes());
    write_bytes(
        &match memory(caller) {
            Ok(memory) => memory,
            Err(errno) => return errno,
        },
        i32_arg(arguments, 1),
        &bytes,
    )
    .map_or_else(|errno| errno, |()| SUCCESS)
}
fn fd_prestat_dir_name(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let guest = {
        let Ok(state) = context.state.lock() else {
            return ERRNO_IO;
        };
        match state.descriptors.get(&i32_arg(arguments, 0)) {
            Some(DescriptorEntry {
                resource: Descriptor::Preopen { guest, .. },
                ..
            }) => guest.clone(),
            _ => return ERRNO_BADF,
        }
    };
    if usize::try_from(i32_arg(arguments, 2))
        .ok()
        .is_none_or(|length| length < guest.len())
    {
        return ERRNO_NAMETOOLONG;
    }
    write_bytes(
        &match memory(caller) {
            Ok(memory) => memory,
            Err(errno) => return errno,
        },
        i32_arg(arguments, 1),
        guest.as_bytes(),
    )
    .map_or_else(|errno| errno, |()| SUCCESS)
}

fn read_guest_path(
    context: &WasiCtx,
    caller: &Caller,
    pointer: u32,
    length: u32,
) -> Result<PathBuf, u16> {
    let bytes = read_bytes(
        &memory(caller)?,
        pointer,
        length,
        context.limits.max_path_bytes,
    )?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ERRNO_INVAL)?;
    let path = PathBuf::from(text);
    if !safe_relative(&path) {
        return Err(ERRNO_PERM);
    }
    Ok(path)
}

fn read_guest_symlink_target(
    context: &WasiCtx,
    caller: &Caller,
    pointer: u32,
    length: u32,
) -> Result<PathBuf, u16> {
    let bytes = read_bytes(
        &memory(caller)?,
        pointer,
        length,
        context.limits.max_path_bytes,
    )?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ERRNO_INVAL)?;
    if text.is_empty() {
        return Err(ERRNO_INVAL);
    }
    Ok(PathBuf::from(text))
}

fn lookup_flags(value: u32) -> Result<bool, u16> {
    if value & !LOOKUPFLAG_SYMLINK_FOLLOW != 0 {
        Err(ERRNO_INVAL)
    } else {
        Ok(value & LOOKUPFLAG_SYMLINK_FOLLOW != 0)
    }
}
fn descriptor_directory(
    context: &WasiCtx,
    fd: u32,
    required_right: u64,
) -> Result<(Dir, u64), u16> {
    let state = context.state.lock().map_err(|_| ERRNO_IO)?;
    match state.descriptors.get(&fd) {
        Some(entry) if entry.rights_base & required_right == 0 => Err(ERRNO_NOTCAPABLE),
        Some(DescriptorEntry {
            resource: Descriptor::Preopen { directory, .. } | Descriptor::Directory { directory },
            rights_inheriting,
            ..
        }) => Ok((directory.try_clone().map_err(io_errno)?, *rights_inheriting)),
        _ => Err(ERRNO_BADF),
    }
}

// Keep ABI decoding, capability checks, opening and descriptor admission together.
#[allow(clippy::too_many_lines)]
fn path_open(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (directory, parent_inheriting) =
            descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_OPEN)?;
        let guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 2),
            i32_arg(arguments, 3),
        )?;
        let oflags = i32_arg(arguments, 4);
        let follow = lookup_flags(i32_arg(arguments, 1))?;
        let mut rights_base = i64_arg(arguments, 5);
        let rights_inheriting = i64_arg(arguments, 6);
        let fd_flags = u16::try_from(i32_arg(arguments, 7)).map_err(|_| ERRNO_INVAL)?;
        if oflags & !0x0f != 0 || fd_flags & !0x1f != 0 {
            return Err(ERRNO_INVAL);
        }
        if rights_base & !parent_inheriting != 0 || rights_inheriting & !parent_inheriting != 0 {
            return Err(ERRNO_NOTCAPABLE);
        }
        if oflags & 1 != 0 {
            let _ = descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_CREATE_FILE)?;
        }
        if oflags & 8 != 0 {
            let _ =
                descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_FILESTAT_SET_SIZE)?;
        }
        if !follow
            && directory
                .symlink_metadata(&guest)
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(ERRNO_LOOP);
        }
        let metadata = directory.metadata(&guest).ok();
        let resource = if oflags & 2 != 0 || metadata.as_ref().is_some_and(Metadata::is_dir) {
            #[cfg(not(windows))]
            if metadata.as_ref().is_some_and(Metadata::is_dir) && rights_base & RIGHT_FD_WRITE != 0
            {
                return Err(ERRNO_ISDIR);
            }
            rights_base &= !(RIGHT_FD_READ
                | RIGHT_FD_SEEK
                | RIGHT_FD_TELL
                | RIGHT_FD_WRITE
                | RIGHT_FD_ALLOCATE
                | RIGHT_FD_FILESTAT_SET_SIZE
                | RIGHT_POLL_FD_READWRITE);
            let opened = if follow {
                directory.open_dir(&guest).map_err(io_errno)?
            } else {
                let start = directory.try_clone().map_err(io_errno)?.into_std_file();
                Dir::from_std_file(
                    cap_primitives::fs::open_dir_nofollow(&start, &guest).map_err(io_errno)?,
                )
            };
            Descriptor::Directory { directory: opened }
        } else {
            let mut options = OpenOptions::new();
            let creates_or_truncates = oflags & (1 | 4 | 8) != 0;
            options
                .read(
                    rights_base & RIGHT_FD_READ != 0
                        || (rights_base & RIGHT_FD_WRITE == 0 && !creates_or_truncates),
                )
                // Windows requires a write-capable host handle for create/truncate even
                // when the guest intentionally requests a descriptor with no I/O rights.
                // Guest access remains constrained by `rights_base` on every host call.
                .write(rights_base & RIGHT_FD_WRITE != 0 || creates_or_truncates)
                .create(oflags & 1 != 0)
                .truncate(oflags & 8 != 0)
                .create_new(oflags & 4 != 0);
            // Use the extension bridge in the existing pinned cap-primitives version.
            // Enforce no-follow during the open as well as the diagnostic metadata check.
            options._cap_fs_ext_follow(if follow {
                cap_primitives::fs::FollowSymlinks::Yes
            } else {
                cap_primitives::fs::FollowSymlinks::No
            });
            Descriptor::File(directory.open_with(&guest, &options).map_err(io_errno)?)
        };
        let descriptor = DescriptorEntry {
            resource,
            rights_base,
            rights_inheriting,
            fd_flags,
        };
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let open_files = state
            .descriptors
            .values()
            .filter(|entry| !matches!(entry.resource, Descriptor::Stdio(_)))
            .count();
        if open_files >= context.limits.max_open_files {
            return Err(ERRNO_NOTSUP);
        }
        let fd = state.next_fd;
        state.next_fd = state.next_fd.checked_add(1).ok_or(ERRNO_NOTSUP)?;
        state.descriptors.insert(fd, descriptor);
        drop(state);
        write_u32(&memory(caller)?, i32_arg(arguments, 8), fd)?;
        audit(
            context,
            "path_open",
            Some(guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_open", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn path_create_directory(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    path_mutation(
        context,
        caller,
        arguments,
        "path_create_directory",
        |directory, path| directory.create_dir(path),
    )
}
fn path_remove_directory(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    path_mutation(
        context,
        caller,
        arguments,
        "path_remove_directory",
        |directory, path| directory.remove_dir(path),
    )
}
fn path_unlink_file(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    path_mutation(
        context,
        caller,
        arguments,
        "path_unlink_file",
        |directory, path| directory.remove_file(path),
    )
}
fn path_mutation(
    context: &WasiCtx,
    caller: &Caller,
    arguments: &[Value],
    operation: &'static str,
    action: impl FnOnce(&Dir, &Path) -> std::io::Result<()>,
) -> u16 {
    let result = (|| {
        let required_right = match operation {
            "path_create_directory" => RIGHT_PATH_CREATE_DIRECTORY,
            "path_remove_directory" => RIGHT_PATH_REMOVE_DIRECTORY,
            "path_unlink_file" => RIGHT_PATH_UNLINK_FILE,
            _ => return Err(ERRNO_INVAL),
        };
        let (directory, _) = descriptor_directory(context, i32_arg(arguments, 0), required_right)?;
        let guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 1),
            i32_arg(arguments, 2),
        )?;
        #[cfg(windows)]
        let guest = {
            let mut guest = guest;
            if matches!(operation, "path_remove_directory" | "path_unlink_file") {
                if let Some(text) = guest.to_str() {
                    let had_trailing_separator = text.ends_with(['/', '\\']);
                    let normalized = text.trim_end_matches(['/', '\\']);
                    let normalized = PathBuf::from(normalized);
                    if had_trailing_separator
                        && directory
                            .metadata(&normalized)
                            .is_ok_and(|metadata| metadata.is_file())
                    {
                        return Err(ERRNO_NOENT);
                    }
                    if operation == "path_remove_directory" && !normalized.as_os_str().is_empty() {
                        guest = normalized;
                    }
                }
            }
            guest
        };
        action(&directory, &guest).map_err(io_errno)?;
        audit(
            context,
            operation,
            Some(guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, operation, None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn path_rename(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (old_directory, _) =
            descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_RENAME_SOURCE)?;
        let old_guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 1),
            i32_arg(arguments, 2),
        )?;
        let (new_directory, _) =
            descriptor_directory(context, i32_arg(arguments, 3), RIGHT_PATH_RENAME_TARGET)?;
        let new_guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 4),
            i32_arg(arguments, 5),
        )?;
        old_directory
            .rename(&old_guest, &new_directory, &new_guest)
            .map_err(rename_errno)?;
        audit(
            context,
            "path_rename",
            Some(old_guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_rename", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn path_link(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (old_directory, _) =
            descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_LINK_SOURCE)?;
        let follow = lookup_flags(i32_arg(arguments, 1))?;
        let old_guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 2),
            i32_arg(arguments, 3),
        )?;
        let (new_directory, _) =
            descriptor_directory(context, i32_arg(arguments, 4), RIGHT_PATH_LINK_TARGET)?;
        let new_guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 5),
            i32_arg(arguments, 6),
        )?;
        let old_link_target = if follow {
            old_directory.canonicalize(&old_guest).map_err(io_errno)?
        } else {
            old_guest.clone()
        };
        old_directory
            .hard_link(&old_link_target, &new_directory, &new_guest)
            .map_err(io_errno)?;
        audit(
            context,
            "path_link",
            Some(old_guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_link", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn path_symlink(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let target = read_guest_symlink_target(
            context,
            caller,
            i32_arg(arguments, 0),
            i32_arg(arguments, 1),
        )?;
        let (directory, _) =
            descriptor_directory(context, i32_arg(arguments, 2), RIGHT_PATH_SYMLINK)?;
        if target.has_root() {
            return Err(ERRNO_NOTCAPABLE);
        }
        let link = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 3),
            i32_arg(arguments, 4),
        )?;
        #[cfg(windows)]
        if link
            .to_str()
            .is_some_and(|text| text.ends_with(['/', '\\']))
        {
            return Err(ERRNO_NOENT);
        }
        #[cfg(windows)]
        if directory.metadata(&link).is_ok() {
            return Err(ERRNO_NOENT);
        }
        create_symlink(&directory, &target, &link).map_err(io_errno)?;
        audit(
            context,
            "path_symlink",
            Some(link.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_symlink", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

#[cfg(not(windows))]
fn create_symlink(directory: &Dir, target: &Path, link: &Path) -> std::io::Result<()> {
    directory.symlink_contents(target, link)
}

#[cfg(windows)]
fn create_symlink(directory: &Dir, target: &Path, link: &Path) -> std::io::Result<()> {
    if safe_relative(target)
        && directory
            .metadata(target)
            .is_ok_and(|metadata| metadata.is_dir())
    {
        directory.symlink_dir(target, link)
    } else {
        directory.symlink_file(target, link)
    }
}

fn path_readlink(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (directory, _) =
            descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_READLINK)?;
        let guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 1),
            i32_arg(arguments, 2),
        )?;
        let buffer_length = usize::try_from(i32_arg(arguments, 4)).map_err(|_| ERRNO_INVAL)?;
        if buffer_length > context.limits.max_io_bytes {
            return Err(ERRNO_INVAL);
        }
        let target = directory.read_link_contents(&guest).map_err(io_errno)?;
        let bytes = guest_filename_bytes(target.as_os_str());
        let copied = bytes.len().min(buffer_length);
        let memory = memory(caller)?;
        write_bytes(&memory, i32_arg(arguments, 3), &bytes[..copied])?;
        write_u32(
            &memory,
            i32_arg(arguments, 5),
            u32::try_from(copied).map_err(|_| ERRNO_INVAL)?,
        )?;
        audit(
            context,
            "path_readlink",
            Some(guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_readlink", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn path_filestat_get(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (directory, _) =
            descriptor_directory(context, i32_arg(arguments, 0), RIGHT_PATH_FILESTAT_GET)?;
        let follow = lookup_flags(i32_arg(arguments, 1))?;
        let guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 2),
            i32_arg(arguments, 3),
        )?;
        let metadata = if follow {
            directory.metadata(&guest)
        } else {
            directory.symlink_metadata(&guest)
        }
        .map_err(io_errno)?;
        let metadata = if metadata.file_type().is_symlink() && !follow {
            metadata
        } else if metadata.is_dir() {
            directory
                .open_dir(&guest)
                .and_then(|child| child.dir_metadata())
                .map_err(io_errno)?
        } else {
            directory
                .open(&guest)
                .and_then(|file| file.metadata())
                .map_err(io_errno)?
        };
        write_filestat(&memory(caller)?, i32_arg(arguments, 4), &metadata)
    })();
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn path_filestat_set_times(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let (directory, _) = descriptor_directory(
            context,
            i32_arg(arguments, 0),
            RIGHT_PATH_FILESTAT_SET_TIMES,
        )?;
        let follow = lookup_flags(i32_arg(arguments, 1))?;
        let guest = read_guest_path(
            context,
            caller,
            i32_arg(arguments, 2),
            i32_arg(arguments, 3),
        )?;
        let flags = u16::try_from(i32_arg(arguments, 6)).map_err(|_| ERRNO_INVAL)?;
        let (atime, mtime) = timestamp_specs(i64_arg(arguments, 4), i64_arg(arguments, 5), flags)?;
        let atime = atime.map(cap_primitives::fs::SystemTimeSpec::from_std);
        let mtime = mtime.map(cap_primitives::fs::SystemTimeSpec::from_std);
        let start = directory.try_clone().map_err(io_errno)?.into_std_file();
        if follow {
            cap_primitives::fs::set_times(&start, &guest, atime, mtime)
        } else {
            cap_primitives::fs::set_times_nofollow(&start, &guest, atime, mtime)
        }
        .map_err(io_errno)?;
        audit(
            context,
            "path_filestat_set_times",
            Some(guest.to_string_lossy().into_owned()),
            SUCCESS,
        );
        Ok(())
    })();
    result.map_or_else(
        |errno| {
            audit(context, "path_filestat_set_times", None, errno);
            errno
        },
        |()| SUCCESS,
    )
}

fn write_filestat(memory: &MemoryHandle, pointer: u32, metadata: &Metadata) -> Result<(), u16> {
    let mut bytes = [0_u8; 64];
    bytes[0..8].copy_from_slice(&1_u64.to_le_bytes());
    bytes[8..16].copy_from_slice(&metadata_identity(metadata).to_le_bytes());
    bytes[16] = if metadata.file_type().is_symlink() {
        7
    } else if metadata.is_dir() {
        3
    } else {
        4
    };
    bytes[24..32].copy_from_slice(&1_u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&metadata.len().to_le_bytes());
    bytes[40..48].copy_from_slice(&metadata_time_nanos(metadata.accessed()).to_le_bytes());
    bytes[48..56].copy_from_slice(&metadata_time_nanos(metadata.modified()).to_le_bytes());
    bytes[56..64].copy_from_slice(&metadata_time_nanos(metadata.created()).to_le_bytes());
    write_bytes(memory, pointer, &bytes)
}

fn metadata_time_nanos(time: std::io::Result<cap_std::time::SystemTime>) -> u64 {
    time.ok()
        .and_then(|time| time.into_std().duration_since(UNIX_EPOCH).ok())
        .and_then(|duration| u64::try_from(duration.as_nanos()).ok())
        .unwrap_or_default()
}

fn metadata_identity(metadata: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        metadata.ino()
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        {
            use cap_primitives::fs::_WindowsByHandle;
            if let Some(file_index) = metadata.file_index() {
                return file_index;
            }
        }
        let created = metadata_time_nanos(metadata.created());
        let modified = metadata_time_nanos(metadata.modified());
        created.rotate_left(17) ^ modified.rotate_left(7) ^ metadata.len()
    }
}

#[allow(clippy::too_many_lines)]
fn sock_accept(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        let flags = u16::try_from(i32_arg(arguments, 1)).map_err(|_| ERRNO_INVAL)?;
        if flags & !FDFLAGS_ALL != 0 {
            return Err(ERRNO_INVAL);
        }
        let memory = memory(caller)?;
        let result_fd_pointer = i32_arg(arguments, 2);
        read_bytes(&memory, result_fd_pointer, 4, 4)?;
        let (listener, accepted_rights) = {
            let state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let entry = state.descriptors.get(&fd).ok_or(ERRNO_BADF)?;
            let Descriptor::TcpListener(listener) = &entry.resource else {
                return Err(ERRNO_NOTSOCK);
            };
            if entry.rights_base & RIGHT_SOCK_ACCEPT == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            (
                listener.try_clone().map_err(socket_errno)?,
                entry.rights_inheriting,
            )
        };
        let (stream, _) = listener.accept().map_err(socket_errno)?;
        stream
            .set_nonblocking(flags & FDFLAG_NONBLOCK != 0)
            .map_err(socket_errno)?;
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let open_files = state
            .descriptors
            .values()
            .filter(|entry| !matches!(entry.resource, Descriptor::Stdio(_)))
            .count();
        if open_files >= context.limits.max_open_files {
            return Err(ERRNO_NOTSUP);
        }
        let accepted_fd = state.next_fd;
        state.next_fd = state.next_fd.checked_add(1).ok_or(ERRNO_NOTSUP)?;
        let descriptor = DescriptorEntry {
            resource: Descriptor::TcpStream(stream),
            rights_base: accepted_rights,
            rights_inheriting: 0,
            fd_flags: flags,
        };
        state.descriptors.insert(accepted_fd, descriptor);
        drop(state);
        write_u32(&memory, result_fd_pointer, accepted_fd)
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "sock_accept", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn sock_recv(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    const RECV_PEEK: u16 = 1;
    const RECV_WAITALL: u16 = 2;
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        let flags = u16::try_from(i32_arg(arguments, 3)).map_err(|_| ERRNO_INVAL)?;
        if flags & !(RECV_PEEK | RECV_WAITALL) != 0 {
            return Err(ERRNO_INVAL);
        }
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        read_bytes(&memory, i32_arg(arguments, 4), 4, 4)?;
        read_bytes(&memory, i32_arg(arguments, 5), 2, 2)?;
        let mut capacity = 0_usize;
        for (pointer, length) in &iovecs {
            read_bytes(&memory, *pointer, *length, context.limits.max_io_bytes)?;
            capacity = capacity
                .checked_add(usize::try_from(*length).map_err(|_| ERRNO_INVAL)?)
                .filter(|total| *total <= context.limits.max_io_bytes)
                .ok_or(ERRNO_INVAL)?;
        }
        let mut stream = {
            let state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let entry = state.descriptors.get(&fd).ok_or(ERRNO_BADF)?;
            let Descriptor::TcpStream(stream) = &entry.resource else {
                return Err(ERRNO_NOTSOCK);
            };
            if entry.rights_base & RIGHT_FD_READ == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            stream.try_clone().map_err(socket_errno)?
        };
        let mut bytes = vec![0_u8; capacity];
        let received = if capacity == 0 {
            0
        } else if flags & RECV_PEEK != 0 {
            stream.peek(&mut bytes).map_err(socket_errno)?
        } else if flags & RECV_WAITALL != 0 {
            read_socket_waitall(&mut stream, &mut bytes)?
        } else {
            stream.read(&mut bytes).map_err(socket_errno)?
        };
        let mut source = 0_usize;
        for (pointer, length) in iovecs {
            let count = usize::try_from(length)
                .map_err(|_| ERRNO_INVAL)?
                .min(received.saturating_sub(source));
            write_bytes(&memory, pointer, &bytes[source..source + count])?;
            source += count;
            if source == received {
                break;
            }
        }
        write_u32(
            &memory,
            i32_arg(arguments, 4),
            u32::try_from(received).map_err(|_| ERRNO_INVAL)?,
        )?;
        write_bytes(&memory, i32_arg(arguments, 5), &0_u16.to_le_bytes())
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "sock_recv", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn read_socket_waitall(stream: &mut std::net::TcpStream, bytes: &mut [u8]) -> Result<usize, u16> {
    let mut received = 0;
    while received < bytes.len() {
        match stream.read(&mut bytes[received..]) {
            Ok(0) => break,
            Ok(count) => received += count,
            Err(_) if received != 0 => break,
            Err(error) => return Err(socket_errno(error)),
        }
    }
    Ok(received)
}

fn sock_send(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        if i32_arg(arguments, 3) != 0 {
            return Err(ERRNO_INVAL);
        }
        let memory = memory(caller)?;
        let iovecs = read_iovecs(&memory, i32_arg(arguments, 1), i32_arg(arguments, 2), 1024)?;
        read_bytes(&memory, i32_arg(arguments, 4), 4, 4)?;
        let mut bytes = Vec::new();
        for (pointer, length) in iovecs {
            let remaining = context.limits.max_io_bytes.saturating_sub(bytes.len());
            let chunk = read_bytes(&memory, pointer, length, remaining)?;
            bytes.extend_from_slice(&chunk);
        }
        let mut stream = {
            let state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let entry = state.descriptors.get(&fd).ok_or(ERRNO_BADF)?;
            let Descriptor::TcpStream(stream) = &entry.resource else {
                return Err(ERRNO_NOTSOCK);
            };
            if entry.rights_base & RIGHT_FD_WRITE == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            stream.try_clone().map_err(socket_errno)?
        };
        let sent = stream.write(&bytes).map_err(socket_errno)?;
        write_u32(
            &memory,
            i32_arg(arguments, 4),
            u32::try_from(sent).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "sock_send", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn sock_shutdown(context: &WasiCtx, _: &Caller, arguments: &[Value]) -> u16 {
    let fd = i32_arg(arguments, 0);
    let result = (|| {
        let how = match i32_arg(arguments, 1) {
            1 => Shutdown::Read,
            2 => Shutdown::Write,
            3 => Shutdown::Both,
            _ => return Err(ERRNO_INVAL),
        };
        let stream = {
            let state = context.state.lock().map_err(|_| ERRNO_IO)?;
            let entry = state.descriptors.get(&fd).ok_or(ERRNO_BADF)?;
            let Descriptor::TcpStream(stream) = &entry.resource else {
                return Err(ERRNO_NOTSOCK);
            };
            if entry.rights_base & RIGHT_SOCK_SHUTDOWN == 0 {
                return Err(ERRNO_NOTCAPABLE);
            }
            stream.try_clone().map_err(socket_errno)?
        };
        stream.shutdown(how).map_err(socket_errno)
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "sock_shutdown", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

#[allow(clippy::too_many_lines)]
fn poll_oneoff(context: &WasiCtx, caller: &Caller, arguments: &[Value]) -> u16 {
    let result = (|| {
        let memory = memory(caller)?;
        let count = usize::try_from(i32_arg(arguments, 2)).map_err(|_| ERRNO_INVAL)?;
        if count == 0 || count > 1024 {
            return Err(ERRNO_INVAL);
        }
        let input_length = count.checked_mul(48).ok_or(ERRNO_FAULT)?;
        let output_length = count.checked_mul(32).ok_or(ERRNO_FAULT)?;
        let subscriptions = read_bytes(
            &memory,
            i32_arg(arguments, 0),
            u32::try_from(input_length).map_err(|_| ERRNO_FAULT)?,
            input_length,
        )?;
        let _ = read_bytes(
            &memory,
            i32_arg(arguments, 1),
            u32::try_from(output_length).map_err(|_| ERRNO_FAULT)?,
            output_length,
        )?;
        let _ = read_bytes(&memory, i32_arg(arguments, 3), 4, 4)?;

        let mut ready = Vec::with_capacity(count);
        let mut pending_clocks = Vec::new();
        for index in 0..count {
            let start = index.checked_mul(48).ok_or(ERRNO_FAULT)?;
            let subscription = &subscriptions[start..start + 48];
            let userdata =
                u64::from_le_bytes(subscription[0..8].try_into().map_err(|_| ERRNO_FAULT)?);
            let event_type = subscription[8];
            match event_type {
                0 => {
                    let clock_id = u32::from_le_bytes(
                        subscription[16..20].try_into().map_err(|_| ERRNO_FAULT)?,
                    );
                    let timeout = u64::from_le_bytes(
                        subscription[24..32].try_into().map_err(|_| ERRNO_FAULT)?,
                    );
                    let flags = u16::from_le_bytes(
                        subscription[40..42].try_into().map_err(|_| ERRNO_FAULT)?,
                    );
                    let now = match clock_now_nanos(context, clock_id) {
                        Ok(now) if flags & !1 == 0 => now,
                        Ok(_) => {
                            ready.push((index, poll_event(userdata, ERRNO_INVAL, 0, 0, 0)));
                            continue;
                        }
                        Err(errno) => {
                            ready.push((index, poll_event(userdata, errno, 0, 0, 0)));
                            continue;
                        }
                    };
                    let wait_nanos = if flags & 1 != 0 {
                        timeout.saturating_sub(now)
                    } else {
                        timeout
                    };
                    let wait = if context.deterministic_clock_nanos.is_some() {
                        Duration::ZERO
                    } else {
                        Duration::from_nanos(wait_nanos)
                    };
                    if wait > context.limits.max_poll_duration {
                        ready.push((index, poll_event(userdata, ERRNO_INVAL, 0, 0, 0)));
                    } else if wait.is_zero() {
                        ready.push((index, poll_event(userdata, SUCCESS, 0, 0, 0)));
                    } else {
                        pending_clocks.push((index, userdata, wait));
                    }
                }
                1 | 2 => {
                    let fd = u32::from_le_bytes(
                        subscription[16..20].try_into().map_err(|_| ERRNO_FAULT)?,
                    );
                    let (errno, nbytes, flags) = fd_poll_result(context, fd, event_type);
                    ready.push((
                        index,
                        poll_event(userdata, errno, event_type, nbytes, flags),
                    ));
                }
                _ => return Err(ERRNO_INVAL),
            }
        }

        if ready.is_empty() {
            let wait = pending_clocks
                .iter()
                .map(|(_, _, wait)| *wait)
                .min()
                .ok_or(ERRNO_INVAL)?;
            let started = std::time::Instant::now();
            std::thread::sleep(wait);
            let elapsed = started.elapsed();
            for (index, userdata, deadline) in pending_clocks {
                if deadline <= elapsed {
                    ready.push((index, poll_event(userdata, SUCCESS, 0, 0, 0)));
                }
            }
        }

        ready.sort_by_key(|(index, _)| *index);
        for (output_index, (_, event)) in ready.iter().enumerate() {
            let destination = i32_arg(arguments, 1)
                .checked_add(
                    u32::try_from(output_index)
                        .map_err(|_| ERRNO_FAULT)?
                        .checked_mul(32)
                        .ok_or(ERRNO_FAULT)?,
                )
                .ok_or(ERRNO_FAULT)?;
            write_bytes(&memory, destination, event)?;
        }
        write_u32(
            &memory,
            i32_arg(arguments, 3),
            u32::try_from(ready.len()).map_err(|_| ERRNO_INVAL)?,
        )
    })();
    let errno = result.as_ref().err().copied().unwrap_or(SUCCESS);
    audit(context, "poll_oneoff", None, errno);
    result.map_or_else(|errno| errno, |()| SUCCESS)
}

fn poll_event(userdata: u64, errno: u16, event_type: u8, nbytes: u64, flags: u16) -> [u8; 32] {
    let mut event = [0_u8; 32];
    event[0..8].copy_from_slice(&userdata.to_le_bytes());
    event[8..10].copy_from_slice(&errno.to_le_bytes());
    event[10] = event_type;
    event[16..24].copy_from_slice(&nbytes.to_le_bytes());
    event[24..26].copy_from_slice(&flags.to_le_bytes());
    event
}

fn fd_poll_result(context: &WasiCtx, fd: u32, event_type: u8) -> (u16, u64, u16) {
    let Ok(mut state) = context.state.lock() else {
        return (ERRNO_IO, 0, 0);
    };
    let Some(entry) = state.descriptors.get_mut(&fd) else {
        return (ERRNO_BADF, 0, 0);
    };
    let required_rights = RIGHT_POLL_FD_READWRITE
        | if event_type == 1 {
            RIGHT_FD_READ
        } else {
            RIGHT_FD_WRITE
        };
    if entry.rights_base & required_rights != required_rights {
        return (ERRNO_NOTCAPABLE, 0, 0);
    }
    match (event_type, &mut entry.resource) {
        (1, Descriptor::File(file)) => {
            let result = file.metadata().and_then(|metadata| {
                file.stream_position()
                    .map(|position| metadata.len().saturating_sub(position))
            });
            result.map_or_else(
                |error| (io_errno(error), 0, 0),
                |nbytes| (SUCCESS, nbytes, 0),
            )
        }
        (1, Descriptor::Stdio(StdioKind::Stdin)) => (SUCCESS, 0, 1),
        (2, Descriptor::File(_) | Descriptor::Stdio(StdioKind::Stdout | StdioKind::Stderr)) => {
            (SUCCESS, 0, 0)
        }
        _ => (ERRNO_BADF, 0, 0),
    }
}

fn audit(context: &WasiCtx, operation: &'static str, path: Option<String>, errno: u16) {
    if let Ok(mut state) = context.state.lock() {
        if state.audit.len() < context.limits.max_audit_events {
            state.audit.push(AuditEvent {
                operation,
                path,
                errno,
            });
        }
    }
}
#[allow(clippy::needless_pass_by_value)]
fn io_errno(error: std::io::Error) -> u16 {
    // FilesystemLoop is not a stable ErrorKind on the pinned Rust 1.85.1.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if error.raw_os_error() == Some(40) {
        return ERRNO_LOOP;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if error.raw_os_error() == Some(62) {
        return ERRNO_LOOP;
    }
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error() {
        match code {
            5 => return ERRNO_ACCES,
            87 | 123 | 131 => return ERRNO_INVAL,
            145 => return ERRNO_NOTEMPTY,
            267 => return ERRNO_NOTDIR,
            1314 => return ERRNO_PERM,
            _ => {}
        }
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => ERRNO_NOENT,
        std::io::ErrorKind::PermissionDenied => ERRNO_PERM,
        std::io::ErrorKind::AlreadyExists => ERRNO_EXIST,
        std::io::ErrorKind::InvalidInput => ERRNO_INVAL,
        std::io::ErrorKind::NotADirectory => ERRNO_NOTDIR,
        std::io::ErrorKind::IsADirectory => ERRNO_ISDIR,
        std::io::ErrorKind::DirectoryNotEmpty => ERRNO_NOTEMPTY,
        _ => ERRNO_IO,
    }
}

fn socket_errno(error: std::io::Error) -> u16 {
    match error.kind() {
        std::io::ErrorKind::WouldBlock => ERRNO_AGAIN,
        std::io::ErrorKind::ConnectionAborted => ERRNO_CONNABORTED,
        std::io::ErrorKind::ConnectionReset => ERRNO_CONNRESET,
        std::io::ErrorKind::Interrupted => ERRNO_INTR,
        std::io::ErrorKind::NotConnected => ERRNO_NOTCONN,
        std::io::ErrorKind::BrokenPipe => ERRNO_PIPE,
        std::io::ErrorKind::TimedOut => ERRNO_TIMEDOUT,
        _ => io_errno(error),
    }
}

fn rename_errno(error: std::io::Error) -> u16 {
    let errno = io_errno(error);
    #[cfg(windows)]
    if errno == ERRNO_NOTEMPTY {
        return ERRNO_ACCES;
    }
    errno
}

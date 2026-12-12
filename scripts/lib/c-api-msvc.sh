#!/usr/bin/env bash
# Git Bash support for the native Windows C ABI checks (MSVC x64).
# shellcheck disable=SC2034,SC2154 # The linkage driver supplies libdir and consumes libs.
msvc_setup() {
    if command -v cl.exe >/dev/null && [[ -n ${LIB:-} ]]; then return; fi
    local vswhere installation devcmd values line key value
    vswhere=$(command -v vswhere.exe || true)
    vswhere=${vswhere:-/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe}
    [[ -x $vswhere ]] || { echo 'Install Visual Studio x64 C++ tools or use its developer prompt.' >&2; return 1; }
    installation=$("$vswhere" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
    devcmd="${installation%$'\r'}\Common7\Tools\VsDevCmd.bat"
    values=$(MSYS2_ARG_CONV_EXCL='*' cmd.exe /d /s /c "call \"$devcmd\" -no_logo -arch=x64 -host_arch=x64 >nul && set")
    while IFS= read -r line; do
        line=${line%$'\r'}
        key=${line%%=*}
        value=${line#*=}
        case "$key" in
            INCLUDE|LIB|LIBPATH) export "$key=$value" ;;
            Path|PATH) PATH="$(cygpath -up "$value"):$PATH"; export PATH ;;
        esac
    done <<<"$values"
    command -v cl.exe >/dev/null || { echo 'MSVC x64 compiler not found' >&2; return 1; }
}

msvc_static_libs() {
    local manifest import_dir import_library
    manifest=$(cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc | "${PYTHON:-python3}" -c '
import json, sys
package = next(p for p in json.load(sys.stdin)["packages"] if p["name"] == "windows_x86_64_msvc" and p["version"] == "0.52.6")
print(package["manifest_path"])
')
    manifest=$(cygpath -au "${manifest%$'\r'}")
    import_dir=$(cygpath -aw "$(dirname "$manifest")/lib")
    import_library="$import_dir\\windows.0.52.0.lib"
    libs=("$(cygpath -aw "$libdir/wasmd_c_api.lib")" "/LIBPATH:$import_dir" "$import_library"
        bcrypt.lib advapi32.lib legacy_stdio_definitions.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib)
}

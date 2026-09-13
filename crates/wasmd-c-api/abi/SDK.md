# wasmd C ABI 1.1 SDK candidate

Development candidate, not a signed or production release. Native-host builds only.
ABI 1.1; 64-bit C11/C++17. Keep the library loaded for the process lifetime.
Read wasmd.h and ABI.txt for caller ownership, thread affinity and pointer contracts.
BUILD.txt records the packaging host/compiler and caller-declared backend selection;
it is not proof of the compiler or feature configuration used to build the libraries.
MANIFEST.sha256 detects file corruption, not malicious replacement of the manifest.

Dynamic linkage: Windows uses wasmd_c_api.dll.lib and wasmd_c_api.dll; Linux/macOS
use libwasmd_c_api.so/.dylib. Set loader search paths explicitly for your deployment.
Static linkage does not mean a fully static OS executable: system CRT/libs remain.
Windows MSVC consumers use /MD and link wasmd_c_api.lib, windows.0.52.0.lib,
bcrypt.lib advapi32.lib legacy_stdio_definitions.lib kernel32.lib ntdll.lib
userenv.lib ws2_32.lib dbghelp.lib. Linux adds -ldl -lpthread -lm.
macOS system-library recipe (-lSystem -lresolv -liconv) requires native CI acceptance.

hello.c and embedding.c are runnable consumer examples. Compile as C11 or C++17,
add this directory to the header/library search paths and select shared or static
libraries explicitly. The static library may be large in debug builds.

The root LICENSE covers wasmd source, not all bundled third-party code. Before public
redistribution, assemble and review dependency licenses/notices, SBOM and provenance
for the exact build. This development bundle is not a completed release-compliance
package. No uploading/publishing is performed by the bundle command.

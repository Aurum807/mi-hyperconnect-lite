// Windows 11 Explorer command. Loaded in a COM surrogate, not in the daemon.
#include <windows.h>
#include <shobjidl.h>
#include <shlwapi.h>
#include <wrl.h>
#include <memory>
#include <string>
#include <string_view>
#pragma comment(linker, "/export:DllGetClassObject,PRIVATE")
#pragma comment(linker, "/export:DllCanUnloadNow,PRIVATE")

using namespace Microsoft::WRL;
extern "C" IMAGE_DOS_HEADER __ImageBase;

static std::wstring folder() {
    std::wstring path(32768, L'\0');
    DWORD len = GetModuleFileNameW(reinterpret_cast<HMODULE>(&__ImageBase),
                                  path.data(), static_cast<DWORD>(path.size()));
    if (!len || len >= path.size()) return {};
    path.resize(len);
    path.resize(path.find_last_of(L'\\') + 1);
    return path;
}

class __declspec(uuid("3ec3a7d2-7af4-47bd-9f1c-40bb6636bd54"))
SendCommand final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, IExplorerCommand> {
public:
    IFACEMETHODIMP GetTitle(IShellItemArray*, PWSTR* out) override {
        return SHStrDupW(L"用小米互联发送", out);
    }
    IFACEMETHODIMP GetIcon(IShellItemArray*, PWSTR* out) override try {
        auto dir = folder();
        if (dir.empty()) return E_FAIL;
        return SHStrDupW((dir + L"MiSend.ico").c_str(), out);
    } catch (...) { return E_OUTOFMEMORY; }
    IFACEMETHODIMP GetToolTip(IShellItemArray*, PWSTR* out) override {
        *out = nullptr;
        return E_NOTIMPL;
    }
    IFACEMETHODIMP GetCanonicalName(GUID* out) override {
        *out = __uuidof(SendCommand);
        return S_OK;
    }
    IFACEMETHODIMP GetState(IShellItemArray* items, BOOL, EXPCMDSTATE* state) override {
        DWORD attrs = 0;
        *state = items && SUCCEEDED(items->GetAttributes(SIATTRIBFLAGS_AND, SFGAO_FILESYSTEM, &attrs))
            && (attrs & SFGAO_FILESYSTEM) ? ECS_ENABLED : ECS_HIDDEN;
        return S_OK;
    }
    IFACEMETHODIMP Invoke(IShellItemArray* items, IBindCtx*) override try {
        DWORD count = 0;
        if (!items || FAILED(items->GetCount(&count)) || !count) return E_INVALIDARG;
        auto dir = folder();
        if (dir.empty()) return E_FAIL;
        auto exe = dir + L"mi-hyperconnect.exe";
        std::wstring args = L"\"" + exe + L"\" --send-ui";
        for (DWORD i = 0; i < count; ++i) {
            ComPtr<IShellItem> item;
            HRESULT hr = items->GetItemAt(i, &item);
            if (FAILED(hr)) return hr;
            PWSTR raw = nullptr;
            hr = item->GetDisplayName(SIGDN_FILESYSPATH, &raw);
            if (FAILED(hr)) return hr;
            std::unique_ptr<wchar_t, decltype(&CoTaskMemFree)> path(raw, CoTaskMemFree);
            std::wstring_view value(path.get());
            if (value.empty() || value.find(L'"') != value.npos) return E_INVALIDARG;
            args += L" \"";
            args += value;
            // Escape trailing backslashes before the closing quote (drive roots).
            for (auto p = value.rbegin(); p != value.rend() && *p == L'\\'; ++p)
                args += L'\\';
            args += L'"';
            if (args.size() >= 32767) return HRESULT_FROM_WIN32(ERROR_FILENAME_EXCED_RANGE);
        }
        STARTUPINFOW si{};
        si.cb = sizeof(si);
        PROCESS_INFORMATION pi{};
        if (!CreateProcessW(exe.c_str(), args.data(), nullptr, nullptr, FALSE,
                            CREATE_NO_WINDOW, nullptr, dir.c_str(), &si, &pi))
            return HRESULT_FROM_WIN32(GetLastError());
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        return S_OK;
    } catch (...) { return E_OUTOFMEMORY; }
    IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
        *flags = ECF_DEFAULT;
        return S_OK;
    }
    IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** out) override {
        *out = nullptr;
        return E_NOTIMPL;
    }
};
CoCreatableClass(SendCommand);

STDAPI DllGetClassObject(REFCLSID cls, REFIID iid, void** out) {
    return Module<InProc>::GetModule().GetClassObject(cls, iid, out);
}
STDAPI DllCanUnloadNow() {
    return Module<InProc>::GetModule().GetObjectCount() == 0 ? S_OK : S_FALSE;
}

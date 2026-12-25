#include <windows.h>
#include <shobjidl.h>
#include <wrl.h>
#include <string>
using Microsoft::WRL::ComPtr;

int wmain() {
    if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) return 1;
    HMODULE dll = LoadLibraryW(L"MiSend.dll");
    if (!dll) return 2;
    auto factory = reinterpret_cast<decltype(&DllGetClassObject)>(GetProcAddress(dll, "DllGetClassObject"));
    CLSID id{};
    if (!factory || FAILED(CLSIDFromString(L"{3ec3a7d2-7af4-47bd-9f1c-40bb6636bd54}", &id))) return 3;
    ComPtr<IClassFactory> f;
    if (FAILED(factory(id, IID_PPV_ARGS(&f)))) return 4;
    ComPtr<IExplorerCommand> cmd;
    if (FAILED(f->CreateInstance(nullptr, IID_PPV_ARGS(&cmd)))) return 5;
    PWSTR title = nullptr, icon = nullptr;
    if (FAILED(cmd->GetTitle(nullptr, &title)) || std::wstring(title) != L"用小米互联发送") return 6;
    if (FAILED(cmd->GetIcon(nullptr, &icon)) || GetFileAttributesW(icon) == INVALID_FILE_ATTRIBUTES) return 7;
    CoTaskMemFree(title);
    CoTaskMemFree(icon);
    if (cmd->Invoke(nullptr, nullptr) != E_INVALIDARG) return 8;
    return 0;
}

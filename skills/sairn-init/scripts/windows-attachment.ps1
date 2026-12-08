$attachmentPolicy = Add-Type -PassThru -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace SairnSetup {
    public static class AttachmentPolicy {
        [DllImport("user32.dll")]
        private static extern IntPtr GetShellWindow();

        [ComImport, Guid("4125dd96-e03a-4103-8f70-e0597d803b9c")]
        private class AttachmentServices { }

        [ComImport, Guid("73db1241-1e85-4581-8e4f-a81e1d0f8c57"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAttachmentExecute {
            void SetClientTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
            void SetClientGuid(ref Guid guid);
            void SetLocalPath([MarshalAs(UnmanagedType.LPWStr)] string path);
            void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string name);
            void SetSource([MarshalAs(UnmanagedType.LPWStr)] string source);
            void SetReferrer([MarshalAs(UnmanagedType.LPWStr)] string referrer);
            [PreserveSig] int CheckPolicy();
            void Prompt(IntPtr parent, int prompt, out int action);
            void Save();
        }

        public static void Confirm(string path, string source) {
            var attachment = (IAttachmentExecute)new AttachmentServices();
            try {
                attachment.SetClientTitle("SAIRN Setup");
                attachment.SetLocalPath(path);
                attachment.SetSource(source);
                var policy = attachment.CheckPolicy();
                if (policy == 1) {
                    int action;
                    var parent = GetShellWindow();
                    if (parent == IntPtr.Zero) throw new InvalidOperationException("Windows attachment approval requires the signed-in Desktop.");
                    attachment.Prompt(parent, 2, out action);
                    if (action != 2) throw new InvalidOperationException("Windows attachment prompt was not accepted.");
                } else if (policy != 0) {
                    throw new InvalidOperationException("Windows blocked this attachment.");
                }
                attachment.Save();
            } finally {
                Marshal.FinalReleaseComObject(attachment);
            }
        }
    }
}
'@ | Where-Object FullName -eq 'SairnSetup.AttachmentPolicy'

function Confirm-WindowsAttachment([string] $Path, [string] $Source) {
    try { $attachmentPolicy::Confirm($Path, $Source) }
    catch { throw "Windows attachment approval failed for $([IO.Path]::GetFileName($Path)): $($_.Exception.GetBaseException().Message)" }
    $zone = Get-Content -LiteralPath $Path -Stream Zone.Identifier -Raw
    if ($zone -notmatch '(?m)^[ \t]*ZoneId[ \t]*=[ \t]*[34][ \t]*\r?$') {
        throw "Windows did not preserve the Internet download zone for $([IO.Path]::GetFileName($Path))."
    }
}

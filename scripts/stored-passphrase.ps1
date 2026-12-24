# The update key's passphrase from Windows Credential Manager, for scripts/release.mjs: the UTF-8 bytes of the generic
# credential given, on stdout in base64, which release.mjs captures and never prints. Nothing, with code 0, when there
# is no such credential. Don't run it by hand: it would show the passphrase (docs/release.md, "Storing it").
param([Parameter(Mandatory)][string]$Target)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System; using System.ComponentModel; using System.Runtime.InteropServices;
public static class StoredCredential {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Credential { public uint Flags, Type; public string TargetName, Comment; public long LastWritten; public uint BlobSize; public IntPtr Blob; public uint Persist, AttributeCount; public IntPtr Attributes; public string TargetAlias, UserName; }
  [DllImport("advapi32", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CredReadW(string target, uint type, uint flags, out IntPtr credential);
  [DllImport("advapi32")] static extern void CredFree(IntPtr credential);
  public static byte[] Read(string target) {
    IntPtr p;
    if (!CredReadW(target, 1 /* CRED_TYPE_GENERIC */, 0, out p)) {
      int e = Marshal.GetLastWin32Error();
      if (e == 1168 /* ERROR_NOT_FOUND */) return new byte[0];
      throw new Win32Exception(e);
    }
    try {
      var c = Marshal.PtrToStructure<Credential>(p);
      var bytes = new byte[c.BlobSize];
      if (c.BlobSize > 0) Marshal.Copy(c.Blob, bytes, 0, bytes.Length);
      return bytes;
    } finally { CredFree(p); }
  }
}
'@
[Console]::Out.Write([Convert]::ToBase64String([StoredCredential]::Read($Target)))

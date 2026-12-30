using System;
using System.IO;
using System.Security.Cryptography;
using System.Threading.Tasks;

// Build the expected digests from the input, without reading the test volume.
public static class ZDriveVhdWriters
{
    public static string[] Write(string[] files, int pass, int mib)
    {
        var expected = new string[files.Length];
        Parallel.For(0, files.Length, i =>
        {
            var rng = new Random(810 + 32 * pass + i);
            byte[] block = new byte[1024 * 1024];
            using (var hash = SHA256.Create())
            using (var stream = new FileStream(files[i], FileMode.CreateNew, FileAccess.Write,
                FileShare.None, 4096, i % 2 == 0 ? FileOptions.None : FileOptions.WriteThrough))
            {
                for (int j = 0; j < mib; j++)
                {
                    rng.NextBytes(block);
                    hash.TransformBlock(block, 0, block.Length, block, 0);
                    // Mix buffered transfers with smaller writes across NTFS cluster boundaries.
                    if (i % 2 == 0)
                        stream.Write(block, 0, block.Length);
                    else
                        for (int offset = 0; offset < block.Length; offset += 65535)
                            stream.Write(block, offset, Math.Min(65535, block.Length - offset));
                    if (j % 16 == 15)
                        stream.Flush(true);
                }
                stream.Flush(true);
                hash.TransformFinalBlock(block, 0, 0);
                expected[i] = BitConverter.ToString(hash.Hash).Replace("-", "");
            }
        });
        return expected;
    }
}

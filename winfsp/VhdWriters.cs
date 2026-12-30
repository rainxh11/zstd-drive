using System;
using System.IO;
using System.IO.MemoryMappedFiles;
using System.Security.Cryptography;
using System.Threading.Tasks;

// Build the expected digests from the input, without reading the test volume.
public static class ZDriveVhdWriters
{
    // Small independent oracle for mixed updates. The backing bytes for each
    // expected digest are generated in memory without reading the disk.
    public static string[] Update(string[] files, int pass)
    {
        var expected = new string[files.Length];
        Parallel.For(0, files.Length, i =>
        {
            var rng = new Random(9147 + 32 * pass + i);
            int[] sizes = { 1, 511, 512, 513, 4095, 4096, 4097, 65535, 65536, 65537, 1048577 };
            byte[] model = new byte[8 * 1024 * 1024 + 17];
            string temp = files[i] + ".pending";
            using (var stream = new FileStream(temp, FileMode.CreateNew,
                FileAccess.ReadWrite, FileShare.Read, 4096,
                i % 2 == 0 ? FileOptions.RandomAccess : FileOptions.WriteThrough))
            {
                rng.NextBytes(model);
                stream.Write(model, 0, model.Length);
                stream.Flush(true);
                // Truncate through a previously written page and regrow by a
                // seek past EOF. Bytes between EOF and the write must be zero.
                int cut = 2 * 1024 * 1024 - 13 - i;
                stream.SetLength(cut);
                Array.Clear(model, cut, model.Length - cut);
                stream.Position = model.Length - 1;
                stream.WriteByte(0x5a);
                model[model.Length - 1] = 0x5a;
                stream.Flush(true);
                using (var reader = new FileStream(temp, FileMode.Open, FileAccess.Read,
                    FileShare.ReadWrite))
                {
                    reader.Position = cut;
                    for (int j = cut; j < cut + 8193; j++)
                        if (reader.ReadByte() != 0)
                            throw new IOException("Nonzero data in a freshly extended file");
                }
                for (int j = 0; j < 55; j++)
                {
                    byte[] update = new byte[sizes[j % sizes.Length]];
                    rng.NextBytes(update);
                    int start = rng.Next(0, model.Length - update.Length + 1);
                    Array.Copy(update, 0, model, start, update.Length);
                    stream.Position = start;
                    stream.Write(update, 0, update.Length);
                    if (j % 11 == 10) stream.Flush(true);
                }
                stream.Flush(true);
                using (var map = MemoryMappedFile.CreateFromFile(stream, null, 0,
                    MemoryMappedFileAccess.ReadWrite, HandleInheritability.None, true))
                using (var view = map.CreateViewAccessor())
                {
                    byte[] update = new byte[65537];
                    rng.NextBytes(update);
                    Array.Copy(update, 0, model, 65535, update.Length);
                    view.WriteArray(65535, update, 0, update.Length);
                    view.Flush();
                }
                stream.Flush(true);
            }
            File.Move(temp, files[i]);
            using (var hash = SHA256.Create())
                expected[i] = BitConverter.ToString(hash.ComputeHash(model)).Replace("-", "");
        });
        return expected;
    }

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

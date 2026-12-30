# Kernel terms

* IRP means Windows I/O request packet. DriverContext holds four pointer-sized fields owned by the active driver during a request.
* Main and paging I/O are the two file resources represented by WinFsp's lock flags. Full means both.
* A top-level IRP identifies the outer operation during recursive I/O. Certain Windows marker values take the place of a real IRP.
* SxS means side by side. The installed driver service name can end in a plus sign followed by an instance identifier.
* A counted string carries a byte length. A Rust slice of u16 holds its UTF-16 code units, including any embedded zeroes.

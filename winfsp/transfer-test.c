/*
 * Exercise WinFsp's inline accessors on local data only. This console test
 * never loads a kernel driver, submits an IRP or opens a device.
 */
#include <sys/driver.h>

int main(void)
{
    __declspec(align(16)) FSP_FSCTL_TRANSACT_REQ previous = {0};
    __declspec(align(16)) FSP_FSCTL_TRANSACT_REQ next = {0};
    IRP irp = {0};

    for (ULONG flags = 0; flags < 4; flags++)
    for (ULONG top = 0; top < 4; top++)
    {
        irp.Tail.Overlay.DriverContext[0] = &previous;
        irp.Tail.Overlay.DriverContext[1] = &next;
        irp.Tail.Overlay.DriverContext[3] = &irp;
        FspIrpSetRequest(&irp, &previous);
        FspIrpSetFlags(&irp, flags);
        FspIrpSetTopFlags(&irp, top);

        FspIrpInitializeTransfer(&irp);
        if (FspIrpRequest(&irp) || FspIrpFlags(&irp) || FspIrpTopFlags(&irp))
            return 1;
        if (irp.Tail.Overlay.DriverContext[0] != &previous ||
            irp.Tail.Overlay.DriverContext[1] != &next ||
            irp.Tail.Overlay.DriverContext[3] != &irp)
            return 2;

        /* New top-level flags must survive installing this transfer's request. */
        FspIrpSetTopFlags(&irp, top);
        FspIrpSetRequest(&irp, &next);
        FspIrpSetFlags(&irp, flags);
        if (FspIrpRequest(&irp) != &next ||
            FspIrpFlags(&irp) != flags || FspIrpTopFlags(&irp) != top)
            return 3;
    }
    return 0;
}

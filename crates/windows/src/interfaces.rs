//! What the "IP Helper" of Windows knows about each network interface.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr, slice,
};

use monitor_core::{FailureCause, NetworkTotal};
use windows::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR, WIN32_ERROR},
    NetworkManagement::{
        IpHelper::{
            FreeMibTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, GetIfTable2, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2, MIB_IF_TABLE2,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
    },
};

pub(crate) struct Interface {
    /// Never used again until the machine restarts.
    pub index: u32,
    pub guid: u128,
    /// As the user sees it, such as "Ethernet".
    pub name: String,
    pub description: String,
    pub if_type: u32,
    pub is_hardware: bool,
    pub is_up: bool,
    /// In bits per second, like the next one.
    pub receive_speed: u64,
    pub transmit_speed: u64,
    pub total: NetworkTotal,
}

pub(crate) fn cause(error: WIN32_ERROR) -> FailureCause {
    // Has the words of the system.
    FailureCause::Other(windows::core::Error::from(error.to_hresult()).message())
}

/// Without those that only filter what goes through another.
pub(crate) fn interfaces() -> Result<Vec<Interface>, FailureCause> {
    let mut table: *mut MIB_IF_TABLE2 = ptr::null_mut();
    // SAFETY: it is given a valid place for the pointer.
    let error = unsafe { GetIfTable2(&mut table) };
    if error != NO_ERROR {
        return Err(cause(error));
    }
    // SAFETY: without an error, the table is there, and has as many rows as it says.
    let rows = unsafe {
        let count = (*table).NumEntries as usize;
        slice::from_raw_parts(ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(), count)
    };
    let interfaces = rows.iter().filter_map(interface).collect();
    // SAFETY: it came from `GetIfTable2`, and `rows` is not used after this.
    unsafe { FreeMibTable(table.cast()) };
    Ok(interfaces)
}

fn interface(row: &MIB_IF_ROW2) -> Option<Interface> {
    const HARDWARE: u8 = 1 << 0;
    const FILTER: u8 = 1 << 1;
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    if flags & FILTER != 0 {
        return None;
    }
    Some(Interface {
        index: row.InterfaceIndex,
        guid: row.InterfaceGuid.to_u128(),
        name: text(&row.Alias),
        description: text(&row.Description),
        if_type: row.Type,
        is_hardware: flags & HARDWARE != 0,
        is_up: row.OperStatus == IfOperStatusUp,
        receive_speed: row.ReceiveLinkSpeed,
        transmit_speed: row.TransmitLinkSpeed,
        total: NetworkTotal {
            received: row.InOctets,
            sent: row.OutOctets,
        },
    })
}

fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|unit| *unit == 0);
    String::from_utf16_lossy(&wide[..end.unwrap_or(wide.len())])
}

/// Each address with the index of its interface. Without those that only work on the same cable.
pub(crate) fn addresses() -> Result<Vec<(u32, IpAddr)>, FailureCause> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    // What Microsoft recommends to start with.
    let mut size = 15 * 1024;
    let mut buffer: Vec<u64>;
    loop {
        // Of `u64`, since the structs need to be aligned to eight bytes.
        buffer = vec![0; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast();
        // SAFETY: the buffer is at least `size` bytes long.
        let error = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(first), &mut size)
        };
        match WIN32_ERROR(error) {
            NO_ERROR => break,
            ERROR_NO_DATA => return Ok(Vec::new()),
            // It then says how much it needs, which may grow again meanwhile.
            ERROR_BUFFER_OVERFLOW => {}
            error => return Err(cause(error)),
        }
    }

    let mut addresses = Vec::new();
    let mut next: *const IP_ADAPTER_ADDRESSES_LH = buffer.as_ptr().cast();
    // SAFETY: the pointers of both lists are null or lead to a valid item inside `buffer`.
    while let Some(adapter) = unsafe { next.as_ref() } {
        // SAFETY: both members of the union are numbers.
        let index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
        // It has another index for each version, if it only has version 6.
        let index = if index == 0 {
            adapter.Ipv6IfIndex
        } else {
            index
        };
        let mut unicast = adapter.FirstUnicastAddress.cast_const();
        // SAFETY: as above.
        while let Some(address) = unsafe { unicast.as_ref() } {
            // SAFETY: Windows wrote it.
            let ip = unsafe { ip(&address.Address) };
            addresses.extend(ip.filter(|ip| !is_link_local(*ip)).map(|ip| (index, ip)));
            unicast = address.Next;
        }
        next = adapter.Next;
    }
    Ok(addresses)
}

/// # Safety
/// `address` must lead to a socket address of the family that it says.
unsafe fn ip(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    // SAFETY: the caller guarantees it. Every address starts with the family.
    unsafe {
        match address.lpSockaddr.as_ref()?.sa_family {
            AF_INET => {
                let address = &*address.lpSockaddr.cast::<SOCKADDR_IN>();
                let bytes = address.sin_addr.S_un.S_addr.to_ne_bytes();
                Some(Ipv4Addr::from(bytes).into())
            }
            AF_INET6 => {
                let address = &*address.lpSockaddr.cast::<SOCKADDR_IN6>();
                Some(Ipv6Addr::from(address.sin6_addr.u.Byte).into())
            }
            _ => None,
        }
    }
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

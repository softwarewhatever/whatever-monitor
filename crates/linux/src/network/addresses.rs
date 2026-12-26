use std::{
    ffi::CStr,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr,
};

/// Each address of this machine, with the name of the adapter that has it. Without those that only
/// work on the same cable, which every adapter has.
pub(super) fn read() -> io::Result<Vec<(String, IpAddr)>> {
    let mut first = ptr::null_mut();
    // SAFETY: it only writes the start of the list to `first`.
    if unsafe { libc::getifaddrs(&raw mut first) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut found = Vec::new();
    let mut next = first;
    // SAFETY: each item of the list, or null at its end, is valid until the list is freed below.
    while let Some(item) = unsafe { next.as_ref() } {
        next = item.ifa_next;
        // SAFETY: the address is null or valid, and of the type that its family says.
        let address = unsafe { read_address(item.ifa_addr) };
        if let Some(address) = address.filter(|address| !is_link_local(address)) {
            // SAFETY: the name is a valid text that ends in a zero.
            let name = unsafe { CStr::from_ptr(item.ifa_name) };
            found.push((name.to_string_lossy().into_owned(), address));
        }
    }
    // SAFETY: it is the list from above, and nothing refers to it any more.
    unsafe { libc::freeifaddrs(first) };
    Ok(found)
}

/// # Safety
/// `address` must be null, or point to an address of the type that its family says.
unsafe fn read_address(address: *const libc::sockaddr) -> Option<IpAddr> {
    // SAFETY: up to the caller.
    let family = unsafe { address.as_ref() }?.sa_family;
    match family.into() {
        libc::AF_INET => {
            // SAFETY: up to the caller.
            let address = unsafe { address.cast::<libc::sockaddr_in>().read_unaligned() };
            let bits = u32::from_be(address.sin_addr.s_addr);
            Some(Ipv4Addr::from_bits(bits).into())
        }
        libc::AF_INET6 => {
            // SAFETY: up to the caller.
            let address = unsafe { address.cast::<libc::sockaddr_in6>().read_unaligned() };
            Some(Ipv6Addr::from(address.sin6_addr.s6_addr).into())
        }
        _ => None,
    }
}

fn is_link_local(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_link_local(),
        IpAddr::V6(address) => address.is_unicast_link_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_machine_can_talk_to_itself() {
        let addresses = read().unwrap();
        let own = ("lo".to_owned(), Ipv4Addr::LOCALHOST.into());
        assert!(addresses.contains(&own), "{addresses:?}");
        assert!(!addresses.iter().any(|(_, address)| is_link_local(address)));
    }
}

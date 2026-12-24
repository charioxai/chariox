//! Numbers where a text can cost more than an ordinary one. An agent's text there always waits for
//! the person's Send, also when the person lets agents text on their own. A number this file does not
//! know counts as one that costs extra.
//!
//! The ranges come from the metadata of libphonenumber (github.com/google/libphonenumber,
//! December 2026): premium-rate, shared-cost and personal numbers, as the shortest starts no ordinary
//! number has. China's service numbers inside each city's own code are left out.

/// The area codes of the USA and Canada. Every other number under +1 is another country's
/// (the Caribbean), a premium one or a service.
const USA_AND_CANADA: &str = "\
    201 202 203 204 205 206 207 208 209 210 212 213 214 215 216 217 218 219 220 223 224 225 226 \
    227 228 229 231 234 235 236 239 240 248 249 250 251 252 253 254 256 257 260 262 263 267 269 \
    270 272 273 274 276 279 281 283 289 301 302 303 304 305 306 307 308 309 310 312 313 314 315 \
    316 317 318 319 320 321 323 324 325 326 327 329 330 331 332 334 336 337 339 341 343 346 347 \
    350 351 352 353 354 360 361 363 364 365 367 368 369 380 382 385 386 401 402 403 404 405 406 \
    407 408 409 410 412 413 414 415 416 417 418 419 423 424 425 428 430 431 432 434 435 437 438 \
    440 442 443 445 447 448 450 458 463 464 468 469 470 472 474 475 478 479 480 484 501 502 503 \
    504 505 506 507 508 509 510 512 513 514 515 516 517 518 519 520 530 531 534 539 540 541 548 \
    551 557 559 561 562 563 564 567 570 571 572 573 574 575 579 580 581 582 584 585 586 587 601 \
    602 603 604 605 606 607 608 609 610 612 613 614 615 616 617 618 619 620 623 626 628 629 630 \
    631 636 639 640 641 645 646 647 650 651 656 657 659 660 661 662 667 669 672 678 680 681 682 \
    683 686 689 701 702 703 704 705 706 707 708 709 712 713 714 715 716 717 718 719 720 724 725 \
    726 727 728 730 731 732 734 737 738 740 742 743 747 748 753 754 757 760 762 763 765 769 770 \
    771 772 773 774 775 778 779 780 781 782 785 786 801 802 803 804 805 806 807 808 810 812 813 \
    814 815 816 817 818 819 820 821 825 826 828 830 831 832 835 838 839 840 843 845 847 848 850 \
    854 856 857 858 859 860 862 863 864 865 867 870 872 873 878 879 901 902 903 904 905 906 907 \
    908 909 910 912 913 914 915 916 917 918 919 920 925 928 929 930 931 934 936 937 938 940 941 \
    942 943 945 947 948 949 951 952 954 956 959 970 971 972 973 975 978 979 980 983 984 985 986 \
    989";

/// Every other country code, with the starts of its ranges that cost extra. Satellite and other
/// networks without a country (+870, +878, +881, +882, +883, +979) are not in it.
const COUNTRIES: &str = "\
    7:80 20:90 27:86,9 30:7,8,90 31:90 32:70,78,90 33:8 34:70,80,90 36:90,91 39:0878,1,8 40:8,9 \
    41:84,87,90 43:8,9 44:70,8,9 45:90 46:649,75,77,900,939,944,99 47:8 48:70,80 \
    49:13,18,700,900 51:80 52:30,50,90 53:807 54:60 55:30,40,4370,486,50,90 56:600 57:1,90 58:9 \
    60:1600 61:1 62:80 63 64:1,5,70,90 65:1 66:1900 81:60,990 82:50,60 84:19 86:160,168,40 \
    90:592,8,9 91:1860,1861,1862 92:1,90 93 94 95 98 211 212:8 213:8 216:811,82,88 218 220 221:8 \
    222 223 224 225 226 227:0 228 229 230:3 231:332 232 233 234 235 236:8 237 238 239 240:9 241 \
    242:8 243 244 245 246 247 248:8 249 250:9 251 252 253 254:9 255:8,9 256:9 257 258 260 261 \
    262:8 263 264:87 265 266 267:9 268:9 269:8 290 291 297:90 298:90 299 350 \
    351:601,607,608,64,7,8 352:801,900,901,905 \
    353:1512,1513,1514,1515,1516,1517,1518,1520,1530,1540,1550,1560,1570,1580,1590,1598,1599,1850,1890,70 \
    354:9 355:7,80,9 356:5 357:7,8,90 358:60,7 359:700,90 370:7,8,9 371:8,9 372:40,70,9 373:8,9 \
    374:80,90 375:8,9 376:1,9 377 378:7 380:90 381:7,9 382:9 383:9 385:6,7 386:8,9 387:8,9 \
    389:5,8 420:700,701,8,9 421:85,86,87,88,89,900,97,98 423:9 500 501 502:1 503:9 504 505 506:9 \
    507:822,855,86,877,878,886,900,981 508:81,82,89 509 590:81,82,89 591 592:9 593 594:81,82,89 \
    595 596:81,82,89 597:9 598:90 599:6 670:70,9 672 673 674 675 676 677 678 679 680 681 682 683 \
    685 686 687:36 688 689 690 691 692 850 852:81,82,83,900 853 855:1900 856 880 886:20,99 \
    960:900 961:80,90,91 962:70,85,9 963 964 965 966:9 967 968:900 970:1 971:70,90 972:12,17,19 \
    973:8,9 974 975 976 977 992 993 994:90 995 996 998";

/// A service's short number written with a country code is shorter than nearly any subscriber's. In
/// the few countries whose ordinary numbers are as short (Saint Helena, the Cook Islands, the
/// Falkland Islands) every number asks.
const SHORTEST_ORDINARY_DIGITS: usize = 9;

pub(crate) fn costs_extra(peer: &str) -> bool {
    let digits = peer.strip_prefix('+').unwrap_or(peer);
    let ordinary = match digits.strip_prefix('1') {
        Some(rest) => in_usa_or_canada(rest),
        None => COUNTRIES.split(' ').any(|country| {
            let (code, ranges) = country.split_once(':').unwrap_or((country, ""));
            digits.strip_prefix(code).is_some_and(|rest| {
                !ranges
                    .split(',')
                    .any(|range| !range.is_empty() && rest.starts_with(range))
            })
        }),
    };
    !ordinary || digits.len() < SHORTEST_ORDINARY_DIGITS
}

/// 976 behind an area code is a premium exchange.
fn in_usa_or_canada(rest: &str) -> bool {
    rest.len() == 10
        && rest.get(3..6) != Some("976")
        && rest
            .get(..3)
            .is_some_and(|area| USA_AND_CANADA.split(' ').any(|known| known == area))
}

#[cfg(test)]
mod tests {
    use super::costs_extra;

    fn all(numbers: &[&str], cost_extra: bool) {
        for number in numbers {
            assert_eq!(costs_extra(number), cost_extra, "{number}");
        }
    }

    #[test]
    fn row_1628_ordinary_numbers_do_not_cost_extra() {
        all(
            &[
                "+12025550143",
                "+14165550143",
                "+491701234567",
                "+447700900123",
                "+33612345678",
                "+41791234567",
                "+436641234567",
                "+61412345678",
                "+34612345678",
                "+393471234567",
                "+8613812345678",
                "+5511987654321",
            ],
            false,
        );
    }

    #[test]
    fn row_1628_under_1_only_the_usa_and_canada_are_ordinary() {
        // Jamaica, the Dominican Republic, the British Virgin Islands, Puerto Rico; premium; a premium
        // exchange; free of charge; personal; not given out; one digit too many.
        all(
            &[
                "+18765550143",
                "+18095550143",
                "+12845550143",
                "+17875550143",
                "+19005550143",
                "+12029760143",
                "+18005550143",
                "+15005550143",
                "+15550000101",
                "+120255501430",
            ],
            true,
        );
    }

    #[test]
    fn row_1628_ranges_that_cost_extra_elsewhere() {
        all(
            &[
                "+499001234567",
                "+491371234567",
                "+491805123456",
                "+447012345678",
                "+449012345678",
                "+33899123456",
                "+41900123456",
                "+43900123456",
                "+34803123456",
                "+31900123456",
                "+390878123456",
            ],
            true,
        );
    }

    #[test]
    fn row_1628_satellite_numbers_cost_extra() {
        all(
            &[
                "+870773123456",
                "+881612345678",
                "+882161234567",
                "+883510012345",
            ],
            true,
        );
    }

    #[test]
    fn row_1628_a_number_nobody_knows_costs_extra() {
        // A country code nobody has, international premium, a short number, nothing at all.
        all(
            &[
                "+210123456789",
                "+999123456789",
                "+979123456789",
                "+4922222",
                "",
                "Bank",
            ],
            true,
        );
    }
}

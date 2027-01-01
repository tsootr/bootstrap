# Where the rules of the reference went

The rules of the language move to the [rule registry](https://github.com/tsootr/lang/blob/main/docs/rules/README.md) of `lang`, one claim for each number ([stage H](core-self-hosting-os.md#stage-h-the-compiler-in-tsootr)). This page says which numbers each old paragraph became, so that nobody has to trust that nothing was lost. An old place is a section of a page and the number of the paragraph, as of version 0.0.1.

## memory.md

| Old place | New rules |
|---|---|
| Values, 1 | R0301 |
| Values, 2 | R0302 |
| Values, 3 | R0303 |
| Plain types and copies, 1 | R0304, R0305, R0306, R0307, R0308 |
| Plain types and copies, 2 | R0309, R0310, R0311 |
| Plain types and copies, 3 | R0312 |
| Plain types and copies, 4 | R0313, R0314 |
| Plain types and copies, 5 | R0310, R0315, R0316, R0317, R0318, R0319 |
| Moves, 1 | R0320, R0321 |
| Moves, 2 | R0322, R0323 |
| Moves, 3 | R0324 |
| Moves, 4 | R0325 |
| Moves, 5 | R0326, R0327, R0328 |
| Moves, 6 | R0329, R0330, R0331 |
| Moves out of patterns, 1 | R0332 |
| Moves out of patterns, 2 | R0333, R0334 |
| Moves out of patterns, 3 | R0335 |
| Parameter conventions, 1 | R0337, R0339, R0340, R0341 |
| Parameter conventions, 2 | R0342 |
| Parameter conventions, 3 | R0343 |
| Parameter conventions, 4 | R0344, R0345 |
| Parameter conventions, 5 | R0346 |
| Borrows, 1 | R0347 |
| Borrows, 2 | R0303, R0348, R0349 |
| Projections, 1 | R0350 |
| Projections, 2 | R0351 |
| Projections, 3 | R0352, R0353, R0354, R0355, R0356 |
| Projections, 4 | R0357, R0358, R0359, R0360, R0361, R0362, R0363 |
| Projections, 5 | R0364, R0365, R0366, R0367, R0368, R0369 |
| Exclusivity, 1 | R0370 |
| Exclusivity, 2 | R0371 |
| Exclusivity, 3 | R0372 |
| Exclusivity, 4 | R0373, R0374 |
| Exclusivity, 5 | R0375 |
| Destruction, 1 | R2001, R2002 |
| Destruction, 2 | R2003, R2004 |
| Destruction, 3 | R2005, R2006 |
| Destruction, 4 | R2007, R2008 |
| Destruction, 5 | R2009 |
| Destruction, 6 | R2010, R2011 |
| Destruction, 7 | R2012, R2013 |
| Destruction, 8 | R2014 |
| `drop`, 1 | R2015, R2016, R2017 |
| `drop`, 2 | R2018, R2019, R2020 |
| `defer` and `errdefer`, 1 | R2021, R2022 |
| `defer` and `errdefer`, 2 | R2023 |
| `defer` and `errdefer`, 3 | R2024, R2025 |
| Initialisation, 1 | R0376, R0377 |
| Initialisation, 2 | R0378 |
| Shared ownership, 1 | R2026, R2027 |
| Shared ownership, 2 | R2028 |
| Shared ownership, 3 | R2029, R2030 |
| Reading through `Box`, `Rc` and `Arc`, 1 | R2031, R2032 |
| Reading through `Box`, `Rc` and `Arc`, 2 | R2033, R2034 |
| Reading through `Box`, `Rc` and `Arc`, 3 | R2035 |
| Reading through `Box`, `Rc` and `Arc`, 4 | R2027, R2036 |
| Reading through `Box`, `Rc` and `Arc`, 5 | R2037, R2038, R2039 |
| Reading through `Box`, `Rc` and `Arc`, 6 | R2040 |
| Functions that don't allocate, 1 | R2041, R2042, R2043 |
| Functions that don't allocate, 2 | R2044, R2045, R2046 |
| Functions that don't allocate, 3 | R2047, R2048 |
| Functions that don't allocate, 4 | R2049, R2050 |
| Functions that don't allocate, 5 | R2051, R2052, R2053 |
| Functions that don't allocate, 6 | R2054 |
| Functions that don't allocate, 7 | R2055, R2056 |
| Functions that don't allocate, 8 | R2057 |
| Parameter conventions, the table | R0336, R0337, R0338 |
| the entry of `E0302` in diagnostics | R0379 |
| `make_mut` in [std/sync](https://github.com/tsootr/lang/blob/main/docs/std/sync.md#sharedptrt-and-syncsharedptrt) | R2058 |

## names-and-bindings.md

| Old place | New rules |
|---|---|
| Source files, 1 | R0101, R1201 |
| Source files, 2 | R0102 |
| Statements, 1 | R0103 |
| Statements, 2 | R0104, R0105 |
| Statements, 3 | R0106, R0107, R0108 |
| Statements, 4 | R0109, R0110, R0111 |
| Identifiers, 1 | R0112 |
| Identifiers, 2 | R0113, R0114, R0115 |
| Identifiers, 3 | R0116, R0117 |
| Identifiers, 4 | R0118, R0119 |
| Bindings, 1 | R0120, R0121, R0122, R0376 |
| Bindings, 2 | R0123, R0125, R0126 |
| Bindings, 3 | R0128 |
| Bindings, 4 | R0123, R0124, R0127, R0129, R0247 |
| Bindings, 5 | R0130, R0131, R0132, R0134 |
| Scopes, 1 | R0135 |
| Scopes, 2 | R0136, R0137 |
| Scopes, 3 | R0138, R0139 |
| Scopes, 4 | R0439, R0441 |
| Scopes, 5 | R0140, R0141 |
| Scopes, 6 | R0142, R0143, R0144 |
| Literals and numbers, 1 | R2101, R2102, R2103, R2104 |
| Literals and numbers, 2 | R2105, R2106 |
| Literals and numbers, 3 | R2115, R2116, R2117, R2118, R2119, R2120, R2121, R2122 |
| Literals and numbers, 4 | R2123, R2124, R2125, R2126, R2127 |
| Literals and numbers, 5 | R2128, R2129 |
| Literals and numbers, 6 | R2108, R2109, R2110, R2111, R2112, R2113, R2114 |
| The entry point, 1 | R0145, R0146, R0147, R0148, R0149 |
| The entry point, 2 | R0150 |
| the entry of `E0125` in diagnostics | R0151 |
| the entry of `E0126` in diagnostics | R0113 |
| the entry of `E0218` in diagnostics | R0133 |
| the entry of `E0219` in diagnostics | R2107 |

## operators.md

| Old place | New rules |
|---|---|
| Precedence, 1 | R2137 |
| Precedence, 2 | R2136 |
| Precedence, 3 | R2136 |
| Precedence, 4 | R2136 |
| Logical operators, 1 | R2144 |
| Logical operators, 2 | R0206 |
| Logical operators, 3 | R2145 |
| Logical operators, 4 | R2146 |
| Bitwise operators, 1 | R2147 |
| Bitwise operators, 2 | R2148 |
| Bitwise operators, 3 | R2149 |
| Bitwise operators, 4 | R2150 |
| Bitwise operators, 5 | R2151 |
| Bitwise operators, 6 | R2152 |
| Bitwise operators, 7 | R2153 |
| The two meanings of `&`, 1 | R2139, R0343 |
| The two meanings of `&`, 2 | R0340, R0343 |
| `|` in patterns, 1 | R2140 |
| `|` in patterns, 2 | R2141 |
| `>>` and type arguments, 1 | R2142 |
| `~` in imports, 1 | R2143 |
| Arithmetic, 1 | R2123, R2124 |
| Arithmetic, 2 | R2135 |
| Arithmetic, 3 | R2130, R2131, R2132, R2133, R2134 |
| Assignment, 1 | R2154 |
| Assignment, 2 | R2155 |
| Assignment, 3 | R2156 |
| Operators for your own types, 1 | R2157, R2158, R2159 |
| Operators for your own types, 2 | R2160 |
| Precedence, the table | R2136 |
| Logical operators and Bitwise operators, the tables | R2144, R2147 |
| Symbols with two meanings, the introduction | R2138 |
| Special tokens | the [reference](https://github.com/tsootr/lang/blob/main/docs/reference/operators.md#symbols-with-two-meanings) |

## expressions.md

| Old place | New rules |
|---|---|
| Blocks and values, 1 | R0201, R0106 |
| Blocks and values, 2 | R0202 |
| Order of evaluation, 1 | R0203 |
| Order of evaluation, 2 | R0204, R0205 |
| Order of evaluation, 3 | R0206 |
| Order of evaluation, 4 | R0207, R0208 |
| `if`, 1 | R0209 |
| `if`, 2 | R0210 |
| `if`, 3 | R0211, R0212, R0213 |
| Pattern tests: `is`, 1 | R0214 |
| Pattern tests: `is`, 2 | R0215 |
| Pattern tests: `is`, 3 | R0216 |
| Pattern tests: `is`, 4 | R0332, R0217, R0219 |
| `guard`, 1 | R0220 |
| `guard`, 2 | R0221 |
| `guard`, 3 | R0215, R0222 |
| `match`, 1 | R0223, R0224, R0225 |
| `match`, 2 | R0226 |
| `match`, 3 | R0227 |
| `match`, 4 | R0228, R0109, R0111 |
| `match`, 5 | R0229 |
| `match`, 6 | R0332, R0217, R0218 |
| Patterns, 1 | R0238 |
| Patterns, 2 | R0236, R0237 |
| Patterns, 3 | R0240, R0241 |
| Loops, 1 | R0242 |
| Loops, 2 | R0243, R0244, R0245, R0246 |
| Loops, 3 | R0248, R0249, R0250, R0251 |
| Loops, 4 | R0247 |
| Loops, 5 | R0209, R0252, R0253 |
| Loops, 6 | R0254, R0255 |
| `break`, `continue` and labels, 1 | R0256, R0257, R2022 |
| `break`, `continue` and labels, 2 | R0258 |
| `break`, `continue` and labels, 3 | R0259, R0260 |
| `break`, `continue` and labels, 4 | R0261 |
| `break`, `continue` and labels, 5 | R0262 |
| `break`, `continue` and labels, 6 | R0263 |
| `break`, `continue` and labels, 7 | R0264 |
| `return`, 1 | R0265, R0266, R2022 |
| `return`, 2 | R0709, R0710 |
| Arrays of one value, 1 | R0267, R0268 |
| Arrays of one value, 2 | R0269 |
| Indexing and bounds checks, 1 | R0270, R0352, R0355 |
| Indexing and bounds checks, 2 | R0271 |
| Indexing and bounds checks, 3 | R0272 |
| Indexing and bounds checks, 4 | R0273, R0274, R0275, R0276, R0277 |
| Patterns, the table | R0230, R0231, R0232, R0233, R0234, R0235, R0239 |

## functions.md

| Old place | New rules |
|---|---|
| Declarations, 1 | R0401 |
| Declarations, 2 | R0402 |
| Declarations, 3 | R0403, R0404 |
| Declarations, 4 | R0405 |
| Declarations, 5 | R0406 |
| Declarations, 6 | R0408, R0409, R0410, R0411, R0412, R0413 |
| Arguments, 1 | R0414, R0415, R0416 |
| Arguments, 2 | R0417, R0418, R0419 |
| Arguments, 3 | R0339, R0340 |
| Arguments, 4 | R0420 |
| Arguments, 5 | R0416 |
| Arguments, 6 | R0421 |
| `comptime` parameters, 1 | R0422 |
| `comptime` parameters, 2 | R0423 |
| `comptime` parameters, 3 | R0424 |
| `comptime` parameters, 4 | R0425 |
| `comptime` parameters, 5 | R0426 |
| `comptime` parameters, 6 | R0427 |
| Closures, 1 | R0428 |
| Closures, 2 | R0429, R0430 |
| Closures, 3 | R0431, R0432, R0433 |
| Closures, 4 | R0434, R0238 |
| Closures, 5 | R0435 |
| Closures, 6 | R0436, R0407 |
| Captures, 1 | R0437 |
| Captures, 2 | R0438, R0439 |
| Captures, 3 | R0440, R0441 |
| Captures, 4 | R0442, R0443 |
| Captures, 5 | R0444, R0445, R0446 |
| Closures in a chain, 1 | R0447, R0448 |
| Closures in a chain, 2 | R0450, R0451 |
| Closures in a chain, 3 | R0452 |
| Closures in a chain, 4 | R0449 |
| Closures in a chain, 5 | R0453 |
| Closures in a chain, 6 | R0454, R0455 |
| Closures in a chain, 7 | R0456 |
| Function types, 1 | R0457 |
| Function types, 2 | R0458, R0459, R0460, R0461, R0341 |
| Function types, 3 | R0462 |
| `comptime` parameters, the last paragraph | R2327, R2329 |

## types.md

| Old place | New rules |
|---|---|
| Structs, 1 | R0501, R0502, R0503 |
| Structs, 2 | R0504 |
| Structs, 3 | R0505, R0506, R0507 |
| Structs, 4 | R0508 |
| Structs, 5 | R0509, R0510, R0511, R0508 |
| Structs, 6 | R0512 |
| Structs, 7 | R0513 |
| Structs, 8 | R0515 |
| Structs, 9 | R0514 |
| Enums, 1 | R0516 |
| Enums, 2 | R0517, R0518, R0519, R0227 |
| Enums, 3 | R0520, R0521, R0522, R0523, R0524 |
| Enums, 4 | R0525 |
| Methods, 1 | R0528, R0529 |
| Methods, 2 | R0530, R0531 |
| Methods, 3 | R0534, R0127 |
| Methods, 4 | R0535 |
| Methods, 5 | R0536, R0537, R0538 |
| Methods, 6 | R0539 |
| Layout, 1 | R0540 |
| Layout, 2 | R0541, R0542 |
| Layout, 3 | R0543 |
| Layout, 4 | R0544, R0545 |
| Layout, 5 | R0546, R0547, R0548, R0549 |
| Layout, 6 | R0550 |
| Layout, 7 | R0551 |
| Traits, 1 | R0601, R0602, R0603 |
| Traits, 2 | R0608, R0609, R0610, R0611, R0612, R0614, R0615, R0419 |
| Traits, 3 | R0604, R0605 |
| Traits, 4 | R0607, R0616 |
| Traits, 5 | R0606, R0613, R0617, R0618, R0619 |
| Coherence, 1 | R0620, R0621 |
| Coherence, 2 | R0622 |
| Coherence, 3 | R0623 |
| Coherence, 4 | R0624 |
| Reserved method names, 1 | R0625, R0626 |
| Reserved method names, 2 | R0627 |
| Reserved method names, 3 | R0626, R2019 |
| Operators, 1 | R2157, R2160 |
| Operators, 2 | R2158, R2159 |
| Operators, 3 | R2157 |
| Method resolution, 1 | R0628, R0629, R0630 |
| Method resolution, 2 | R0628, R0631, R0632, R2031 |
| Method resolution, 3 | R0633, R0634, R0635 |
| Method resolution, 4 | R0636 |
| Method resolution, 5 | R0531, R0532, R0533 |
| Dynamic dispatch, 1 | R0638, R0639, R0640 |
| Dynamic dispatch, 2 | R0641, R0642, R0643, R0644, R0341 |
| Dynamic dispatch, 3 | R0645 |
| Dynamic dispatch, 4 | R0646, R0647, R0648 |
| Dynamic dispatch, 5 | R0649, R0650, R0651 |
| Dynamic dispatch, 6 | R0652, R0653 |
| Dynamic dispatch, 7 | R0654, R0655 |
| Dynamic dispatch, 8 | R0656, R0657 |
| Generics, 1 | R2301, R2302 |
| Generics, 2 | R2303, R2304, R2305, R2306, R2307, R2308, R2309 |
| Generics, 3 | R2311, R2312 |
| Generics, 4 | R2313, R2314, R2315, R2318 |
| Generics, 5 | R2316, R2317, R2319 |
| Generics, 6 | R2310, R2320, R2321 |
| Generics, 7 | R2322, R2323, R2324 |
| Generics, 8 | R2325 |
| Generics, 9 | R2326 |
| Length parameters, 1 | R2327, R2328 |
| Length parameters, 2 | R2329, R2330 |
| Length parameters, 3 | R2331, R2332, R2333 |
| Length parameters, 4 | R2334, R2335 |
| Length parameters, 5 | R2336, R2337 |
| Length parameters, 6 | R2325 |
| Type aliases | R0526, R0527 |
| after the rules of Method resolution | R0637 |

## builtin-types.md

| Old place | New rules |
|---|---|
| How values are shown, 1 | R2223 |
| How values are shown, 2 | R2224 |
| How values are shown, 3 | R2225 |
| How values are shown, 4 | R2226 |
| How values are shown, 5 | R2227, R2228 |
| How values are shown, 6 | R2230 |
| How values are shown, 7 | R2231, R2232 |
| How values are shown, 8 | R2229 |
| Scalars, the table and its notes | R2201, R2202, R2203 |
| Types the compiler implements | R2207, R2208 |
| Text and bytes, Collections, Ownership and sharing, Time, the tables | the [overview](https://github.com/tsootr/lang/blob/main/docs/reference/built-in-types.md#overview); the methods are in std-docs |
| Option and Result | R2204, R0115 |
| Option and Result, that functions declare failure with `fails` | R0707, R0732 |
| Concurrency, the table | R0901, R0957, R0974 |
| Core traits, the table and its notes | R2212, R2213, R2214 |
| Implementations of the built-in types | R2215, R2216, R2217, R2205, R0304 |
| How values are shown, the tables | R2218, R2219 |
| Visible escapes | R2220, R2221 |
| Prelude functions | R2206, R2209, R2210, R2211, R2020 |
| Prelude functions, `isolate` | R0761 |
| Capabilities (prelude names) | R1008 |

## errors.md

| Old place | New rules |
|---|---|
| Optional values, 1 | R0701 |
| Optional values, 2 | R0702, R0341 |
| Optional values, 3 | R0703 |
| Optional values, 4 | R0704, R0705 |
| Optional values, 5 | R0706 |
| Failing functions, 1 | R0707 |
| Failing functions, 2 | R0708 |
| Failing functions, 3 | R0709, R0710, R0711 |
| Failing functions, 4 | R0712 |
| Failing functions, 5 | R0713 |
| Failing functions, 6 | R0714 |
| Calling a failing function, 1 | R0715 |
| Calling a failing function, 2 | R0716 |
| Calling a failing function, 3 | R0710 |
| Calling a failing function, 4 | R0717 |
| `catch`, 1 | R0721 |
| `catch`, 2 | R0722 |
| `catch`, 3 | R0723, R0724, R0725, R0728 |
| `catch`, 4 | R0726, R0727 |
| `catch`, 5 | R0729 |
| `catch`, 6 | R0730 |
| `catch`, 7 | R0731 |
| Error polymorphism, 1 | R0462, R0719 |
| Error polymorphism, 2 | R0720 |
| Error polymorphism, 3 | R0718 |
| `Result`, 1 | R0732 |
| `Result`, 2 | R0733, R0734 |
| `Result`, 3 | R0735 |
| `Result`, 4 | R0736 |
| `Result`, 5 | R0737 |
| Error types, 1 | R0738, R0739, R0740 |
| Error types, 2 | R0741, R0742, R0743, R0744, R0745, R0746, R0747 |
| Error types, 3 | R0747, R0748 |
| Error types, 4 | R0749, R0750, R0751, R0752 |
| Error types, 5 | R0753 |
| HTTP responses, 1 | R0754 |
| HTTP responses, 2 | R0755 |
| HTTP responses, 3 | R0755, R0756 |
| HTTP responses, 4 | R0757 |
| Panics, 1 | R0758 |
| Panics, 2 | R0759 |
| Panics, 3 | R0760, R0761 |
| Panics, 4 | R0762 |
| `Error` requires `Show` and `Debug` | R0740, R2213 |

## modules.md

| Old place | New rules |
|---|---|
| Modules, 1 | R1201, R1203, R1204 |
| Modules, 2 | R1201 |
| Modules, 3 | R1202 |
| Imports, 1 | R1205 |
| Imports, 2 | R1206 |
| Imports, 3 | R1208, R1209, R1210, R0632 |
| Imports, 4 | R1211, R1212 |
| Imports, 5 | R1211 |
| Imports, 6 | R1213 |
| Imports, 7 | R1214 |
| Imports, 8 | R1215 |
| Imports, 9 | R1216 |
| Imports, 10 | R1217, R1218 |
| Imports, 11 | R2206 |
| Imports, 12 | R1219 |
| Imports, 13 | R0138, R1220 |
| Imports, 14 | R1203, R1221 |
| Visibility, 1 | R1227 |
| Visibility, 2 | R1225 |
| Visibility, 3 | R1228 |
| Visibility, 4 | R1229, R1230, R1231 |
| Visibility, 5 | R0504, R0513 |
| Visibility, 6 | R1223, R1224, R1226 |
| Visibility, 7 | R1222 |
| Packages, 1 | R1232 |
| Packages, 2 | R1233 |
| Packages, 3 | R1234 |
| Packages, 4 | R1235 |
| Packages, 5 | R1236 |
| Packages, 6 | R1237 |
| Packages, 7 | R1238, R1240, R1241 |
| Packages, 8 | R1242, R1243 |
| Packages, 9 | R1244, R1245 |
| Editions, 1 | R1246 |
| Editions, 2 | R1247 |
| Editions, 3 | R1248 |
| E1206 and E1205 in the list of errors | R1207, R1239 |
| Visibility, the table | R1222 |

## capabilities.md

| Old place | New rules |
|---|---|
| Declaring a capability, 1 | R1001 |
| Declaring a capability, 2 | R1002, R1003 |
| Declaring a capability, 3 | R1004, R1005 |
| Requiring capabilities, 1 | R1006 |
| Requiring capabilities, 2 | R1006 |
| Requiring capabilities, 3 | R1007 |
| Requiring capabilities, 4 | R1008 |
| Providing capabilities, 1 | R1009, R1010, R1011 |
| Providing capabilities, 2 | R1012 |
| Providing capabilities, 3 | R1013 |
| Providing capabilities, 4 | R1014, R1015, R1016, R1017 |
| Providing capabilities, 5 | R1017, R1018, R1019 |
| Implementations that need capabilities, 1 | R1020, R1021 |
| Implementations that need capabilities, 2 | R1022 |
| Implementations that need capabilities, 3 | R1023, R1024 |
| Implementations that need capabilities, 4 | R1025 |
| Implementations that need capabilities, 5 | R1026 |
| Implementations that need capabilities, 6 | R1027, R1028 |
| Implementations that need capabilities, 7 | R1029 |
| Implementations that need capabilities, 8 | R0306 |
| Where capabilities come from, 1 | R1030, R0150 |
| Where capabilities come from, 2 | R1031, R1032, R1033 |
| Where capabilities come from, 3 | R1037 |
| Where capabilities come from, 4 | R1034, R1035, R0435 |
| Where capabilities come from, 5 | R1036 |
| The rights of a program, 1 | R1038 |
| The rights of a program, 2 | R0151 |
| The rights of a program, 3 | R1039 |
| The rights of a program, 4 | R1040 |
| The rights of a program, 5 | R1041 |
| The rights of a program, 6 | R1042 |
| The rights of a program, 7 | R1043 |
| The rights of a program, 8 | R1044 |
| The rights of a program, 9 | R1045 |
| Performance, 1 | R1046 |
| Performance, 2 | R1047 |

## contracts.md

| Old place | New rules |
|---|---|
| Declarations, 1 | R1701, R1706 |
| Declarations, 2 | R1702 |
| Declarations, 3 | R1703 |
| Declarations, 4 | R1704 |
| Declarations, 5 | R1705 |
| Declarations, 6 | R1706 |
| Restrictions on contract bodies, 1 | R1709 |
| Restrictions on contract bodies, 2 | R1712 |
| Restrictions on contract bodies, 3 | R1710, R1716 |
| Restrictions on contract bodies, 4 | R1714 |
| Restrictions on contract bodies, 5 | R1711, R1713 |
| Clause lists, 1 | R1717, R1728 |
| Clause lists, 2 | R1718 |
| Clause lists, 3 | R1719, R1720, R1721, R1722, R1723 |
| Clause lists, 4 | R1724 |
| Clause lists, 5 | R1709, R1710, R1711, R1715 |
| Clause lists, 6 | R1725, R1726 |
| Clause lists, 7 | R1727 |
| Type invariants, 1 | R1728 |
| Type invariants, 2 | R1729, R1730 |
| Type invariants, 3 | R1731 |
| Type invariants, 4 | R1709, R1710, R1711 |
| Contracts on trait methods, 1 | R0607 |
| Contracts on trait methods, 2 | R0616 |
| Contracts on trait methods, 3 | R1732, R1733 |
| Contracts as functions, 1 | R1707 |
| Contracts as functions, 2 | R1708 |
| Checking, 1 | R1734, R1736, R1742 |
| Checking, 2 | R1735 |
| Checking, 3 | R1737, R1738 |
| Checking, 4 | R1739 |
| Checking, 5 | R1737 |
| Checking, 6 | R1740 |
| The report, 1 | R1742 |
| The report, 2 | R1743 |
| The report, 3 | R1744 |
| The report, 4 | R1745 |
| The report, 5 | R1747 |
| The report, 6 | R1746 |
| Checking, the text before the table | R1741 |
| Checking, the table | R1736 |

## concurrency.md

| Old place | New rules |
|---|---|
| Tasks and scopes, 1 | R0901, R0902 |
| Tasks and scopes, 2 | R0903, R0904, R0905 |
| Tasks and scopes, 3 | R0904, R0905 |
| Tasks and scopes, 4 | R0907, R0906 |
| Tasks and scopes, 5 | R0908 |
| Tasks and scopes, 6 | R0910, R0909 |
| Tasks and scopes, 7 | R0912, R0911, R0913 |
| Tasks and scopes, 8 | R0914, R0915 |
| Tasks and scopes, 9 | R0916 |
| Captures, 1 | R0917 |
| Captures, 2 | R0918, R0919 |
| Captures, 3 | R0920 |
| Captures, 4 | R0921 |
| Captures, 5 | R0922 |
| Captures, 6 | R0923, R0924, R0925 |
| Captures, 7 | R0924, R0923 |
| `Send`, 1 | R0926 |
| `Send`, 2 | R0927 |
| `Send`, 3 | R0928 |
| `Send`, 4 | R0929 |
| `Send`, 5 | R0931, R0930 |
| `Send`, 6 | R0932, R0930 |
| `Send`, 7 | R0933, R0934 |
| Failure and cancellation, 1 | R0936, R0935, R0937 |
| Failure and cancellation, 2 | R0938, R0937, R0939 |
| Failure and cancellation, 3 | R0941 |
| Failure and cancellation, 4 | R0940, R0937 |
| Failure and cancellation, 5 | R0943, R0944, R0947, R0945, R0946 |
| Failure and cancellation, 6 | R0948 |
| Failure and cancellation, 7 | R0942 |
| Failure and cancellation, 8 | R0949 |
| Timeouts and races, 1 | R0950, R0951, R0952 |
| Timeouts and races, 2 | R0953 |
| Timeouts and races, 3 | R0954, R0955, R0956 |
| Channels, 1 | R0957, R0958 |
| Channels, 2 | R0958, R0959 |
| Channels, 3 | R0960, R0961 |
| Channels, 4 | R0961, R0962 |
| Channels, 5 | R0963, R0964, R0965, R0966 |
| Channels, 6 | R0967 |
| Parallel loops, 1 | R0968, R0969, R0970 |
| Parallel loops, 2 | R0971, R0972 |
| Parallel loops, 3 | R0973 |
| Shared state, 1 | R0975, R0974 |
| Shared state, 2 | R0976 |

## testing.md

| Old place | New rules |
|---|---|
| Test declarations, 1 | R2401, R2402 |
| Test declarations, 2 | R2403, R2404 |
| Test declarations, 3 | R2405, R2406 |
| Test declarations, 4 | R2407 |
| Test declarations, 5 | R1032 |
| When a test fails, 1 | R2408 |
| When a test fails, 2 | R2408 |
| When a test fails, 3 | R2408 |
| Assertions, 1 | R2410 |
| Assertions, 2 | R2411, R2412 |
| Assertions, 3 | R2413 |
| Assertions, 4 | R2414 |
| Assertions, 5 | R0717 |
| Assertions, 6 | R2415 |
| Assertions, 7 | R2416 |
| Table tests, 1 | R2417 |
| Table tests, 2 | R2418, R2409 |
| Table tests, 3 | R2419 |
| Table tests, 4 | R2420 |
| Table tests, 5 | R2421 |
| Property tests, 1 | R2422, R2423 |
| Property tests, 2 | R2424 |
| Property tests, 3 | R2425, R2426 |
| Property tests, 4 | R2427, R2428, R2429 |
| Property tests, 5 | R2430 |
| Property tests, 6 | R2431 |
| Property tests, 7 | R2432, R2433, R2421 |
| Attributes of tests, 1 | R2434, R2436, R2435 |
| Attributes of tests, 2 | R2438 |
| Attributes of tests, 3 | R2439, R2437 |
| Attributes of tests, 4 | R2440 |
| Attributes of tests, 5 | R2449 |
| Snapshots, 1 | R2441 |
| Snapshots, 2 | R2442 |
| Snapshots, 3 | R2443 |
| Snapshots, 4 | R2444 |
| Snapshots, 5 | R2445 |
| Running tests, 1 | R2446 |
| Running tests, 2 | R2447 |
| Running tests, 3 | R2448 |
| Running tests, 4 | R2450 |
| Attributes of tests, the table | R2437 |
| When a test fails, the last sentence | R2409 |
| Assertions, the last sentence of the 5th paragraph | R0717 |

## attributes.md

| Old place | New rules |
|---|---|
| `comptime`, 1 | R1301, R1302 |
| `comptime`, 2 | R1303, R1304 |
| `comptime`, 3 | R1305 |
| `comptime`, 4 | R1306 |
| `comptime`, 5 | R1307, R1308 |
| `comptime`, 6 | R1309 |
| `comptime`, 7 | R1311, R1312, R1310 |
| `comptime`, 8 | R1313 |
| `comptime`, 9 | R1315, R1314 |
| Reflection, 1 | R1316, R1317 |
| Reflection, 2 | R1318, R1319, R1320 |
| Reflection, 3 | R1321, R1322, R1323 |
| Reflection, 4 | R1324 |
| Reflection, 5 | R1317 |
| Derives, 1 | R1325, R1326, R1327 |
| Derives, 2 | R1335, R1329, R1336 |
| Derives, 3 | R1328 |
| Derives, 4 | R1331, R1330 |
| Derives, 5 | R1329 |
| Derives, 6 | R1332 |
| Derives, 7 | R1333 |
| Derives, 8 | R1334 |
| Code in a `quote`, 1 | R1336 |
| Code in a `quote`, 2 | R1337 |
| Code in a `quote`, 3 | R1338 |
| Code in a `quote`, 4 | R1339 |
| Code in a `quote`, 5 | R1340 |
| Attributes, 1 | R1341 |
| Attributes, 2 | R1342 |
| Attributes, 3 | R1343 |
| Attributes, 4 | R1344 |
| Attributes, 5 | R1345, R1346, R1347 |
| Attributes, 6 | R1349 |
| Attributes, 7 | R1350 |
| Attributes, 8 | R1351 |
| Attributes, 9 | R1352 |
| Attributes read by derives, 1 | R1353 |
| Attributes read by derives, 2 | R1354 |
| Attributes read by derives, 3 | R1355 |
| Attributes read by derives, 4 | R1356, R1357 |
| Template literals, 1 | R1358 |
| Template literals, 2 | R1359 |
| Template literals, 3 | R1360, R1361 |
| Template literals, 4 | R1362 |
| Template literals, 5 | R1363 |
| Attributes read by the compiler, the table | R1347, R1348, R1351 |
| Reflection, primitive types | R1319 |

## system-layer.md

| Old place | New rules |
|---|---|
| Permission, 1 | R1901, R1906 |
| Permission, 2 | R1902, R1903 |
| Permission, 3 | R1904 |
| Permission, 4 | R1905 |
| Marks, 1 | R1907 |
| Marks, 2 | R1908, R1910, R1911 |
| Marks, 3 | R1909 |
| Marks, 4 | R1918, R1908 |
| Marks, 5 | R1912 |
| Marks, 6 | R1913, R1917 |
| Addresses and tasks, 1 | R1925 |
| Addresses and tasks, 2 | R1926 |
| Addresses and tasks, 3 | R1926, R1912 |
| Addresses and tasks, 4 | R1927, R1928 |
| Addresses and tasks, 5 | R1929 |
| What system code has to leave true, 1 | R1930 |
| What system code has to leave true, 2 | R1931 |
| What system code has to leave true, 3 | R1932 |
| What system code has to leave true, 4 | R1933 |
| What system code has to leave true, 5 | R1934 |
| What system code has to leave true, 6 | R1935 |
| What system code has to leave true, 7 | R1936 |
| What system code has to leave true, 8 | R1937 |
| Memory layout, 1 | R1939, R1940, R1941 |
| Memory layout, 2 | R1942, R1943, R1944 |
| Memory layout, 3 | R1945, R1946 |
| Memory layout, 4 | R1947 |
| Memory layout, 5 | R1948 |
| Memory layout, 6 | R1918 |
| Memory layout, 7 | R1949 |
| Memory layout, 8 | R1923, R1922 |
| Memory access, 1 | R1921, R1919 |
| Memory access, 2 | R1950, R1951 |
| Memory access, 3 | R1952 |
| Memory access, 4 | R1954, R1953, R1955 |
| Memory access, 5 | R1956, R1957 |
| Memory access, 6 | R1958, R1959 |
| Memory access, 7 | R1960 |
| Memory access, 8 | R1920 |
| The image, 1 | R2601, R2602 |
| The image, 2 | R2603 |
| The image, 3 | R2604, R2605 |
| The image, 4 | R2607, R2606 |
| The image, 5 | R2608, R2607 |
| The image, 6 | R2609 |
| The image, 7 | R2610 |
| What the target has, 1 | R2611 |
| What the target has, 2 | R2612 |
| What the target has, 3 | R2613 |
| What the target has, 4 | R2614 |
| What the target has, 5 | R2615, R2616 |
| Memory, 1 | R2617 |
| Memory, 2 | R2618, R2619 |
| Memory, 3 | R2620 |
| Memory, 4 | R2621, R2622 |
| The end of a program, 1 | R2623 |
| The end of a program, 2 | R2624 |
| The end of a program, 3 | R2625 |
| The end of a program, 4 | R2626 |
| The end of a program, 5 | R2627 |
| The end of a program, 6 | R2628 |
| Instructions of the processor, 1 | R2634, R2633 |
| Instructions of the processor, 2 | R2635, R2636 |
| Instructions of the processor, 3 | R2637 |
| Instructions of the processor, 4 | R2638 |
| Instructions of the processor, 5 | R2639 |
| Instructions of the processor, 6 | R2640 |
| Interrupts, 1 | R2641, R2642 |
| Interrupts, 2 | R2643, R2644 |
| Interrupts, 3 | R2645 |
| Interrupts, 4 | R2646, R2647 |
| Interrupts, 5 | R2648 |
| Interrupts, 6 | R2649 |
| Interrupts, 7 | R2650 |
| Interrupts, 8 | R2651 |
| Functions that the program supplies, 1 | R2629, R2630 |
| Functions that the program supplies, 2 | R2631 |
| Functions that the program supplies, 3 | R2632 |
| Testing system code, 1 | R1961 |
| Testing system code, 2 | R1962 |
| Testing system code, 3 | R1963 |
| Testing system code, 4 | R1964 |
| Testing system code, 5 | R1965 |
| Testing system code, 6 | R1966 |
| Testing system code, 7 | R1967 |
| Where system code is allowed | R1901, R1906, R1912, R1913 |
| What stays checked | R1914 |
| What system code has to leave true, the last paragraph | R1938 |
| Running it | R1916 |
| Tools | R1915, R1961 |
| Addresses, the table | R1917, R1918, R1919, R1920 |
| Values as bytes | R1924, R1922 |
| Values as bytes, the last paragraph | about the inside of the standard library: the source of `std/sys` |
| Calling functions of the operating system and of drivers, Per platform | R1968 |
| Processor and kernel built-ins, the table | what exists is in `std/sys`; the rest comes with R1968 |
| Instructions of the processor, the table | R2633 |
| Programs without an operating system, the introduction | R2601, R2606 |

## interop.md

| Old place | New rules |
|---|---|
| Declarations, 1 | R2501 |
| Declarations, 2 | R2502 |
| Declarations, 3 | R2503, R2504 |
| Declarations, 4 | R2505 |
| Declarations, 5 | R2506 |
| Declarations, 6 | R2507 |
| Types, 1 | R2508 |
| Types, 2 | R2509 |
| Types, 3 | R2510 |
| Types, 4 | R2511 |
| Types, 5 | R2512 |
| Types, 6 | R2513 |
| Libraries, 1 | R2514 |
| Libraries, 2 | R2515 |
| Libraries, 3 | R2516 |
| Libraries, 4 | R2517 |
| Libraries, 5 | R2518 |
| Libraries, 6 | R2519 |
| Calls, 1 | R2520 |
| Calls, 2 | R2521, R2522 |
| Calls, 3 | R2523 |
| Calls, 4 | R2524 |
| Calls, 5 | R2525 |
| What C may do, 1 | R2526 |
| What C may do, 2 | R2527 |
| What C may do, 3 | R2528 |
| What C may do, 4 | R2529 |
| What C may do, 5 | R2530 |
| Running and testing, 1 | R2531 |
| Running and testing, 2 | R2532 |
| Running and testing, 3 | R2533 |
| Running and testing, 4 | R2534 |

## grammar.md

| Old place | New rules |
|---|---|
| Changes since version 0, 1 | R2740 |
| Changes since version 0, 2 | R2311, R2312 |
| Changes since version 0, 3 | R0119 |
| Changes since version 0, 4 | R1020 |
| Changes since version 0, 5 | R2304 |
| Changes since version 0, 6 | R2732 |
| Changes since version 0, 7 | R0649 |
| Changes since version 0, 8 | R0606 |
| Changes since version 0, 9 | R0638, R0639 |
| Changes since version 0, 10 | R2415 |
| Changes since version 0, 11 | R2144, R2147, R2737, R2738 |
| Changes since version 0, 12 | R2725 |
| Changes since version 0, 13 | R0358 |
| Changes since version 0, 14 | R2721 |
| Lexical, Items, Types, Statements, Expressions, Patterns | the [grammar](https://github.com/tsootr/lang/blob/main/docs/reference/grammar.md) |
| Lexical, the notes | R2701, R2703, R2704, R2705, R2706, R2707, R2708, R2709, R2710, R2711, R2712, R2713, R2714, R2715, R2716, R2717, R2718, R2719, R2720, R2721 |
| Statement terminators | R0103, R0104, R0106, R0108, R0109, R0110, R2702 |
| Ambiguity notes | R2142, R2143, R2722, R2723, R2724, R2725, R2726, R2727, R2728, R2729, R2730, R2731, R2732, R2734, R2140, R2138 |
| fn_decl, the order of the clauses | R2733 |
| keywords.md: Reserved keywords | R0118, R0119, R2735 |
| keywords.md: Contextual keywords | R2736 |
| keywords.md: Reserved method names | R0625, R0626 |
| keywords.md: Words of other languages | R2737, R2738 |

## runtime.md

| Old place | New rules |
|---|---|
| Drop order (normative), 1 | R2003, R2004, R2059 |
| Drop order (normative), 2 | R2002 |
| Drop order (normative), 3 | R2005 |
| Drop order (normative), 4 | R2060 |
| Drop order (normative), 5 | R2006, R2061 |
| Drop order (normative), 6 | R2007, R2008 |
| Compilation pipeline | the stages are explained in the source of the compiler |
| Scheduler | R2801, R2802, R2803, R2804 |
| I/O | R2803, R2805 |
| Allocator | R2809 |
| Panics | R0758, R0760, R0761, R2009, R2012, R2808, R2809, R0762, R2807 |
| Exit codes | R2806 |
| Signals and shutdown | R2810 |
| Interop | R2502 |
| Observability | R2811 |
| kernels.md | R1364 |

## versions.md

| Old place | New rules |
|---|---|
| Versions, 1 | R3001 |
| Versions, 2 | R3002 |
| Versions, 3 | R3003 |
| Versions, 4 | R3004 |
| The core, 1 | R3005 |
| The core, 2 | R3005 |
| The core, 3 | R3006 |
| Changes of the core, 1 | R3007 |
| Changes of the core, 2 | R3008 |
| Changes of the core, 3 | R3009 |
| Changes of the core, 4 | R3010 |
| Changes of the core, 5 | R3011 |

## cli.md

| Old place | New rules |
|---|---|
| `tsootr.toml`, 1 | R2903, R1239 |
| `tsootr.toml`, 2 | R2902 |
| `tsootr.toml`, 3 | R2901 |
| `tsootr.toml`, 4 | R2905, R2906, R1201 |
| Release builds, 1 | R2914 |
| Release builds, 2 | R2912 |
| Release builds, 3 | R2913 |
| Release builds, 4 | R2915 |
| Release builds, 5 | R2916 |
| Debugging, 1 | R2916 |
| Debugging, 2 | R2916 |
| Debugging, 3 | R2916 |
| Debugging, 4 | R2917 |
| Debugging, 5 | R2916 |
| Debugging, 6 | R2916 |
| `tsootr check`, 1 | R2918 |
| `tsootr check`, 2 | R2918 |
| `tsootr check`, 3 | R2919 |
| `tsootr check`, 4 | R2920 |
| `tsootr check`, 5 | R2921 |
| `tsootr check`, 6 | R2922 |
| `tsootr audit --system`, 1 | R2918, R2931 |
| `tsootr audit --system`, 2 | R2932 |
| `tsootr audit --system`, 3 | R2932 |
| `tsootr audit --system`, 4 | R2931 |
| `tsootr audit --system`, 5 | R2931 |
| `tsootr audit --system`, 6 | R2934 |
| `tsootr audit --system`, 7 | R2933 |
| `tsootr audit --system`, 8 | R2934 |
| `tsootr audit --system`, 9 | R2939 |
| `tsootr audit --system`, 10 | R2936 |
| `tsootr audit --system`, 11 | R2935, R2922 |
| `tsootr audit --caps`, 1 | R2937 |
| `tsootr audit --caps`, 2 | R2937 |
| `tsootr audit --caps`, 3 | R2937 |
| `tsootr audit --caps`, 4 | R2938 |
| `tsootr audit --caps`, 5 | R2939 |
| `tsootr audit --caps`, 6 | R2940, R2922 |
| `tsootr audit --caps`, 7 | R2941 |
| Lints, 1 | R2942, R2943 |
| Lints, 2 | R2945 |
| Lints, 3 | R2948, R1243 |
| Lints, 4 | R2946 |
| Lints, 5 | R2947 |
| Lints, 6 | R0258 |
| Lints, 7 | R0312 |
| Lints, 8 | R2438 |
| Lints, 9 | R0420 |
| Lints, 10 | R0753 |
| Lints, 11 | R0731 |
| Lints, 12 | R2739 |
| The table of commands | the [reference](https://github.com/tsootr/lang/blob/main/docs/reference/tool.md) |
| Commands that are planned | R2930 |
| `tsootr.toml`, the table | R2901, R2904 |
| `tsootr build` | R2907, R2908, R2909, R2910, R2911 |
| Lints, the table of the book | R2944 |
| `tsootr test` flags | R2925, R2926, R2927 |
| `tsootr run` | R2923, R2924, R2925 |
| `tsootr fmt` | R2928 |
| Environment variables | R2801, R2805, R2929 |
| no old place: what the compiler does with a call of a function value | R0463 |
| no old place: what the compiler and the pages of `std` say about a derive in general | R2222 |
| no old place: what the compiler does with the arms of a `select` | R0977, R0978 |

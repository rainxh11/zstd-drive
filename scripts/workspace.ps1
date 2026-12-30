param([Parameter(Mandatory)][string]$src)
$ErrorActionPreference='Stop'
$null=New-Item -ItemType Directory "$src\src"
@"
[package]
name="scratch"
version="0.1.0"
edition="2024"
[workspace]
members=["a","b"]
[dependencies]
a={path="a"}
b={path="b"}
"@ | Set-Content "$src\Cargo.toml"
foreach($n in 'a','b'){
    $null=New-Item -ItemType Directory "$src\$n\src"
    "[package]\nname=""$n""\nversion=""0.1.0""\nedition=""2024""".Replace('\n', [Environment]::NewLine) | Set-Content "$src\$n\Cargo.toml"
    'pub fn value()->u32{21}' | Set-Content "$src\$n\src\lib.rs"
}
'fn main(){println!("{}",a::value()+b::value())}' | Set-Content "$src\src\main.rs"

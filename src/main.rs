use std::error::Error;
use std::fs;
use std::io::{IoSlice, Read, Write};
use std::process::exit;
use std::thread::sleep;
use std::time::Duration;
use anyhow::anyhow;
use dialoguer::console::style;
use dialoguer::Select;
use serialport::{available_ports, SerialPort, SerialPortInfo};
use structopt::StructOpt;

static BADAPPLE: &[u8] = include_bytes!("badapple.gtr");
static CUBICLE: &[u8] = include_bytes!("cubicle.gtr");

#[derive(Debug, PartialEq, StructOpt)]
#[structopt(
    name = "gtld",
    about = "gametank (flash) loader"
)]
struct Opt {
    #[structopt(subcommand)]
    subcommand: Subcommands,
}
#[derive(Debug, PartialEq, StructOpt)]
enum Subcommands {
    Load { file: Option<String> },
    Checksum { }, // unimplemented
    Dump { }, // unimplemented
}

fn main() {
    let opt: Opt = Opt::from_args();

    match opt.subcommand {
        Subcommands::Load { file } => {
            let mut port = get_port().expect("failed to open port");
            load_rom(&mut port, file).expect("failed to load rom");
        }
        Subcommands::Checksum { .. } => {
            println!("not implemented");
        }
        Subcommands::Dump { .. } => {
            println!("not implemented");
        }
    }
}

fn get_port() -> anyhow::Result<Box<dyn SerialPort>> {
    let ports = available_ports().expect("No ports found!");

    // filter ports for USB serial on linux/windows/macos
    let ports = ports.iter().filter(|port| {
        port.port_name.contains("USB") ||
        port.port_name.contains("COM") ||
        port.port_name.contains("usb")
    }).collect::<Vec<&SerialPortInfo>>();

    match ports.as_slice() {
        [] => {
            println!("No USB serial ports found! Are you in the dialout group?");
            Err(anyhow::anyhow!("No USB serial ports found!"))
        },
        [p] => {
            println!("Using {}", p.port_name);
            let mut port = serialport::new(&p.port_name, 115_200)
                .timeout(Duration::from_millis(20000))
                .open()
                .expect("Failed to open port");

            Ok(port)
        }
        ports => {
            println!("Multiple USB serial ports found");

            let port_names: Vec<String> = ports.iter().map(|port| port.port_name.clone()).collect();

            let selected = Select::new()
                .with_prompt("Select your USB serial port")
                .default(0)
                .items(&port_names)
                .interact().expect("this should work?");

            let mut port = serialport::new(&port_names[selected], 115_200)
                .timeout(Duration::from_millis(20000))
                .open()
                .expect("Failed to open port");

            Ok(port)
        }
    }
}

fn load_rom(port: &mut Box<dyn SerialPort>, file: Option<String>) -> anyhow::Result<String> {
    // probably return a checksum?
    let path = file.ok_or_else(|| anyhow::anyhow!("No file provided"))?;
    let rom_buffer = fs::read(&path)?;

    read_output(port);
    write_all(port, rom_buffer);

    port.flush()?;

    Ok("go check it".to_string())
}

pub fn read_output(port: &mut Box<dyn SerialPort>) {
    // Read whatever's there
    let mut buf = [0u8; 1024];
    match port.read(&mut buf) {
        Ok(n) if n > 0 => {
            let line = String::from_utf8_lossy(&buf[..n]);
            let mut styled = style(&line).dim();
            if line.contains(">") {
                styled = styled.italic();
            }
            println!("{}", styled);
        }
        _ => panic!("Waited too long for output"),
    }
    port.flush().ok();
}

pub fn write_bank(port: &mut Box<dyn SerialPort>, bank: u8, data: &[u8]) {
    let crc32_in = crc32fast::hash(data);

    port.write_all(format!("shift {:X}\r", bank).as_bytes()).expect("Failed to write bank");
    port.flush().ok();
    read_output(port);

    let chunks = data.len() / 4096;

    for chunk in 0..chunks {
        let chunk_start = chunk * 4096;
        let chunk_end = chunk_start + 4096;

        // Send the header alone
        let header = format!("writeMulti {:X} 1000\r", chunk_start);
        port.write_all(header.as_bytes()).expect("write header failed");
        port.flush().ok();

        sleep(Duration::from_millis(50));

        port.write_all(&data[chunk_start..chunk_end]).expect("write data failed");
        port.flush().ok();

        sleep(Duration::from_millis(20));

        wait_for_str(port, "ACK");
    }

    port.write_all("checksum 0 4000\r".as_bytes()).expect("failed to get checksum");
    let checksum = wait_for_str(port, "CRC32");

    if checksum.contains(&format!("{:X}", crc32_in)) {
        println!("{}", style("Checksum valid").green());
    }
}

fn wait_for_str(port: &mut Box<dyn SerialPort>, contains: &str) -> String {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];

    loop {
        match port.read(&mut byte) {
            Ok(1) => {
                if byte[0] == b'\n' {
                    let line = String::from_utf8_lossy(&buf);
                    let mut styled = style(&line).dim();
                    if line.contains(">") {
                        styled = styled.italic();
                    }
                    println!("{}", styled);

                    if line.contains(contains) {
                        return line.to_string();
                    } else {
                        buf.clear(); // reset for next line
                    }
                } else {
                    buf.push(byte[0]);
                }
            }
            _ => continue,
        }
    }
}


pub fn write_all(port: &mut Box<dyn SerialPort>, data: Vec<u8>) {
    let mut data = data.to_vec();
    let remainder = data.len() % 16_384;
    if remainder != 0 {
        data.splice(0..0, std::iter::repeat(0xFF).take(16_384 - remainder));
    }

    let num_banks = data.len() / 16_384; // # of 16k banks
    let first_bank = 128 - num_banks;
    println!("Writing {} bank(s)", num_banks);

    port.write_all(b"reset\r").expect("reset failed");
    port.flush().ok();
    wait_for_str(port, "OK");

    port.write_all(b"eraseChip\r").expect("erase failed");
    port.flush().ok();
    wait_for_str(port, "Done");

    for (idx, shifted_bank) in (first_bank..128).enumerate() {
        let start = idx * 16384;
        let end = (idx+1) * 16384;

        let hash = crc32fast::hash(&data[start..end]);
        if hash == 0xAB_54_D2_86 {
            continue;
        }
        write_bank(port, shifted_bank as u8, &data[start..end]);
    }
}

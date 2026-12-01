use anyhow::{Context, Result, anyhow, bail, ensure};
use bluer::rfcomm::{Profile, ProfileHandle, Role, Stream};
use bluer::{Device, Session, Uuid};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Duration, sleep, timeout};

const SPP: Uuid = Uuid::from_u128(0x00001101_0000_1000_8000_00805f9b34fb);
const MARKER: [u8; 3] = [0xfe, 0xdc, 0xba];
const AUTH_PASS: &[u8] = b"\x02pass";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Playback {
    Music = 1,
    Movie = 2,
}

impl TryFrom<u8> for Playback {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            1 => Ok(Self::Music),
            2 => Ok(Self::Movie),
            _ => bail!("Unknown playback mode {value}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Noise(pub [u8; 9]);

impl Noise {
    pub fn mode(self) -> u8 {
        self.0[0]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Equalizer {
    pub current: u8,
    pub frequencies: [u16; 10],
    pub presets: Vec<(u8, [i8; 10])>,
}

impl Equalizer {
    pub fn gains(&self, mode: u8) -> Option<[i8; 10]> {
        self.presets
            .iter()
            .find(|(id, _)| id & 0x7f == mode)
            .map(|(_, gains)| *gains)
    }
}

pub struct Headset {
    stream: Stream,
    sequence: u8,
    pub device: Device,
    _profile: ProfileHandle,
    _session: Session,
}

impl Headset {
    pub async fn connect() -> Result<Self> {
        let session = Session::new().await.context("BlueZ is unavailable")?;
        let mut paired = Vec::new();
        for name in session.adapter_names().await? {
            let adapter = session.adapter(&name)?;
            for address in adapter.device_addresses().await? {
                let device = adapter.device(address)?;
                if !device.is_paired().await.unwrap_or(false) {
                    continue;
                }
                let name = device.name().await.unwrap_or_default().unwrap_or_default();
                if name.to_ascii_lowercase().starts_with("jlab jbuds lux anc") {
                    paired.push(device);
                }
            }
        }
        let mut device = None;
        for candidate in paired {
            if candidate.is_connected().await.unwrap_or(false) {
                ensure!(
                    device.is_none(),
                    "Connect one JBuds Lux ANC headset at a time"
                );
                device = Some(candidate);
            }
        }
        let device =
            device.context("Connect your paired JBuds Lux ANC in Linux Bluetooth settings")?;
        let mut profile = session
            .register_profile(Profile {
                uuid: SPP,
                name: Some("JBuds Control".into()),
                role: Some(Role::Client),
                require_authentication: Some(true),
                auto_connect: Some(false),
                ..Profile::default()
            })
            .await
            .context("Could not register the Bluetooth serial profile")?;

        let accept = async {
            while let Some(request) = profile.next().await {
                if request.device() == device.address() {
                    return request
                        .accept()
                        .context("Could not accept the headset control channel");
                }
                request.reject(bluer::rfcomm::ReqError::Rejected);
            }
            bail!("BlueZ closed the serial profile")
        };
        let connect = async {
            device
                .connect_profile(&SPP)
                .await
                .context("Could not open the headset control channel")
        };
        let (_, stream) = timeout(Duration::from_secs(8), async {
            tokio::try_join!(connect, accept)
        })
        .await
        .context("The headset did not open its control channel")??;

        // The headset can retain a request sequence across RFCOMM connections.
        let sequence = (getrandom::u32().map_err(|error| anyhow!("{error}"))? % 255 + 1) as u8;
        let mut headset = Self {
            stream,
            sequence,
            device,
            _profile: profile,
            _session: session,
        };
        timeout(Duration::from_secs(4), headset.authenticate())
            .await
            .context("The headset did not answer the control handshake")??;
        Ok(headset)
    }

    async fn authenticate(&mut self) -> Result<()> {
        self.stream.write_all(&frame(0xc0, 6, &[0, 1])).await?;
        sleep(Duration::from_millis(60)).await;
        let mut query = [0; 17];
        getrandom::fill(&mut query[1..]).map_err(|error| anyhow!("{error}"))?;
        self.stream.write_all(&query).await?;

        let mut verified = false;
        let mut answered = false;
        loop {
            match self.stream.read_u8().await? {
                0 if verified => {
                    let mut challenge = [0; 16];
                    self.stream.read_exact(&mut challenge).await?;
                    let mut response = [1; 17];
                    response[1..].copy_from_slice(&crate::auth::proof(challenge));
                    self.stream.write_all(&response).await?;
                    answered = true;
                }
                1 if !verified => {
                    let mut proof = [0; 16];
                    self.stream.read_exact(&mut proof).await?;
                    ensure!(
                        proof == crate::auth::proof(query[1..].try_into()?),
                        "The headset rejected the control handshake"
                    );
                    self.stream.write_all(AUTH_PASS).await?;
                    verified = true;
                }
                2 if answered => {
                    let mut pass = [0; 4];
                    self.stream.read_exact(&mut pass).await?;
                    ensure!(
                        &pass == b"pass",
                        "The headset did not confirm the control handshake"
                    );
                    return Ok(());
                }
                0xfe => {
                    let _ = self.read_frame().await?;
                }
                byte => bail!("Unexpected headset handshake byte {byte:#04x}"),
            }
        }
    }

    async fn read_frame(&mut self) -> Result<(u8, u8, Vec<u8>)> {
        let mut header = [0; 6];
        self.stream.read_exact(&mut header).await?;
        ensure!(
            header.starts_with(&MARKER[1..]),
            "Invalid headset frame header"
        );
        let len = u16::from_be_bytes([header[4], header[5]]) as usize;
        ensure!(len <= 4096, "Invalid headset frame length");
        let mut payload = vec![0; len + 1];
        self.stream.read_exact(&mut payload).await?;
        ensure!(payload.pop() == Some(0xef), "Invalid headset frame ending");
        Ok((header[2], header[3], payload))
    }

    async fn exchange(&mut self, opcode: u8, data: &[u8]) -> Result<Vec<u8>> {
        let seq = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        let payload: Vec<u8> = [seq].into_iter().chain(data.iter().copied()).collect();
        self.stream
            .write_all(&frame(0xc0, opcode, &payload))
            .await?;
        loop {
            ensure!(
                self.stream.read_u8().await? == MARKER[0],
                "Invalid headset frame marker"
            );
            let (flags, incoming, payload) = self.read_frame().await?;
            if flags & 0x80 != 0 {
                if flags & 0x40 != 0
                    && let Some(&notification_seq) = payload.first()
                {
                    self.stream
                        .write_all(&frame(0, incoming, &[0, notification_seq]))
                        .await?;
                }
                continue;
            }
            if incoming == opcode
                && let [status, response_seq, rest @ ..] = payload.as_slice()
                && *response_seq == seq
            {
                ensure!(
                    *status == 0,
                    "The headset rejected command {opcode:#04x} (status {status})"
                );
                return Ok(rest.to_vec());
            }
        }
    }

    async fn request(&mut self, opcode: u8, data: &[u8]) -> Result<Vec<u8>> {
        timeout(Duration::from_secs(3), self.exchange(opcode, data))
            .await
            .with_context(|| format!("The headset did not answer command {opcode:#04x}"))?
    }

    pub async fn playback(&mut self) -> Result<Playback> {
        let reply = self.request(0xc1, &32u32.to_be_bytes()).await?;
        let value = *attribute(&reply, 5)
            .and_then(|value| value.first())
            .context("The headset did not report its playback mode")?;
        value.try_into()
    }

    pub async fn set_playback(&mut self, mode: Playback) -> Result<()> {
        let reply = self.request(0xc0, &[2, 5, mode as u8]).await?;
        ensure!(
            reply.first() == Some(&0),
            "The headset rejected the playback mode"
        );
        ensure!(
            self.playback().await? == mode,
            "The headset did not switch playback modes"
        );
        Ok(())
    }

    async fn system(&mut self, mask: u32) -> Result<Vec<u8>> {
        let params = [
            0xff,
            (mask >> 24) as u8,
            (mask >> 16) as u8,
            (mask >> 8) as u8,
            mask as u8,
        ];
        let reply = self.request(7, &params).await?;
        ensure!(
            reply.first() == Some(&0xff),
            "The headset returned the wrong settings group"
        );
        Ok(reply[1..].to_vec())
    }

    pub async fn noise(&mut self) -> Result<Noise> {
        let reply = self.system(1 << 13).await?;
        Ok(Noise(
            attribute(&reply, 13)
                .context("The headset did not report noise control")?
                .try_into()?,
        ))
    }

    pub async fn noise_modes(&mut self) -> Result<Vec<Noise>> {
        let reply = self.system(1 << 14).await?;
        let data =
            attribute(&reply, 14).context("The headset did not report noise control options")?;
        let (&count, modes) = data.split_first().context("Empty noise control options")?;
        ensure!(
            modes.len() == usize::from(count) * 9,
            "Invalid noise control options"
        );
        Ok(modes
            .chunks_exact(9)
            .map(|mode| Noise(mode.try_into().unwrap()))
            .collect())
    }

    pub async fn set_noise(&mut self, noise: Noise) -> Result<()> {
        let parameters: Vec<u8> = [0xff, 10, 13].into_iter().chain(noise.0).collect();
        self.request(8, &parameters).await?;
        ensure!(
            self.noise().await?.mode() == noise.mode(),
            "The headset did not switch noise modes"
        );
        Ok(())
    }

    pub async fn equalizer(&mut self) -> Result<Equalizer> {
        let reply = self.system((1 << 4) | (1 << 12)).await?;
        let current = *attribute(&reply, 4)
            .and_then(|value| value.first())
            .context("The headset did not report its EQ preset")?
            & 0x7f;
        let data = attribute(&reply, 12).context("The headset did not report its EQ presets")?;
        let (frequencies, presets) = data
            .get(1..)
            .and_then(|body| body.split_at_checked(20))
            .context("Invalid equalizer settings")?;
        ensure!(
            data[0] == 10 && presets.len().is_multiple_of(11),
            "Invalid equalizer settings"
        );
        let frequencies = std::array::from_fn(|i| {
            u16::from_be_bytes([frequencies[2 * i], frequencies[2 * i + 1]])
        });
        let presets = presets
            .chunks_exact(11)
            .map(|preset| (preset[0], std::array::from_fn(|i| preset[i + 1] as i8)))
            .collect();
        Ok(Equalizer {
            current,
            frequencies,
            presets,
        })
    }

    pub async fn set_equalizer(&mut self, mode: u8, custom: Option<[i8; 10]>) -> Result<()> {
        let equalizer = self.equalizer().await?;
        let &(id, gains) = equalizer
            .presets
            .iter()
            .find(|(id, _)| id & 0x7f == mode)
            .context("This EQ preset is unavailable")?;
        let values = custom.unwrap_or(gains);
        ensure!(
            custom.is_none() || mode == 6,
            "Only Custom EQ can be edited"
        );
        let mut parameters = vec![0xff, 12, 4, id];
        if id & 0x80 != 0 {
            parameters[1] += 1;
            parameters.push(10);
        }
        parameters.extend(values.map(|gain| gain as u8));
        self.request(8, &parameters).await?;
        let current = self.equalizer().await?;
        ensure!(
            current.current == mode && (custom.is_none() || current.gains(6) == custom),
            "The headset did not apply the EQ settings"
        );
        Ok(())
    }
}

fn frame(flags: u8, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let length = (payload.len() as u16).to_be_bytes();
    [
        MARKER.as_slice(),
        &[flags, opcode],
        &length,
        payload,
        &[0xef],
    ]
    .concat()
}

pub fn attribute(mut attributes: &[u8], kind: u8) -> Option<&[u8]> {
    while let Some((&len, rest)) = attributes.split_first() {
        let (field, remaining) = rest.split_at_checked(len as usize)?;
        let (&id, data) = field.split_first()?;
        if id == kind {
            return Some(data);
        }
        attributes = remaining;
    }
    None
}

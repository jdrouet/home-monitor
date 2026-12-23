use std::io::{self, BufRead, Write};

use config::HealthCollectorConfig;
use garmin_connect::{GarminConnect, TokenFile};

use crate::prompt::prompt_line;

pub async fn login(health: &HealthCollectorConfig) -> anyhow::Result<()> {
    let garmin = GarminConnect::new(TokenFile::new(health.token_file.clone()))?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout();
    let (email, password) = read_credentials(&mut input, &mut output)?;
    garmin
        .login(&email, &password, || {
            prompt_line(&mut input, &mut output, "MFA code")
        })
        .await?;
    println!("Logged in; the tokens are saved.");
    Ok(())
}

fn read_credentials(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<(String, String)> {
    let email = prompt_line(input, output, "Garmin email")?;
    let password = rpassword::prompt_password("Garmin password: ")?;
    Ok((email, password))
}

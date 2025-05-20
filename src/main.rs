#![no_std]
#![no_main]

use embassy_rp::gpio::{Input, Pull};
use core::cell::RefCell;
use defmt::*;
use display_interface_spi::SPIInterface;
use embassy_embedded_hal::shared_bus::blocking::spi::SpiDevice;
use embassy_executor::Spawner;
use embassy_rp::{
    gpio::{Level, Output},
    spi::{Config as SpiConfig, Polarity, Phase, Spi},
};
use embassy_sync::blocking_mutex::{raw::NoopRawMutex, Mutex};
use embassy_time::{Delay, Timer};
use embedded_graphics::{
    mono_font::{ascii::FONT_10X20, MonoTextStyle},
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{PrimitiveStyleBuilder, Rectangle},
    text::{Baseline, Text},
};
use ili9341::{DisplaySize240x320, Ili9341, Orientation};
use panic_probe as _;
use {defmt_rtt as _, embassy_rp as _};

// Game constants
const GRID_SIZE: usize = 16; // Size of each cell in pixels
const SCORE_AREA_HEIGHT: usize = 40; // Height of the score display area
const GAME_AREA_HEIGHT: usize = 320 - SCORE_AREA_HEIGHT; // game field
const GRID_WIDTH: usize = 240 / GRID_SIZE; // Number of cells horizontally (15)
const GRID_HEIGHT: usize = GAME_AREA_HEIGHT / GRID_SIZE; // Number of cells vertically (17)
const INITIAL_SNAKE_LENGTH: usize = 3;
const MAX_SNAKE_LENGTH: usize = 100; // Max snake size



#[derive(Copy, Clone, PartialEq)]
enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Copy, Clone, PartialEq)]
struct GridPoint {
    x: usize,
    y: usize,
}

struct Snake {
    body: [(usize, usize); MAX_SNAKE_LENGTH],
    length: usize,
}

impl Snake {
    fn new(start_x: usize, start_y: usize, initial_length: usize) -> Self {
        let mut snake = Snake {
            body: [(0, 0); MAX_SNAKE_LENGTH],
            length: initial_length,
        };
        
        for i in 0..initial_length {
            snake.body[i] = (start_x, start_y + i);
        }
        
        snake
    }
    
    fn head(&self) -> (usize, usize) {
        self.body[0]
    }
    
    fn contains(&self, x: usize, y: usize) -> bool {
        for i in 0..self.length {
            if self.body[i] == (x, y) {
                return true;
            }
        }
        false
    }
    
    fn push_head(&mut self, x: usize, y: usize) {
        for i in (1..self.length).rev() {
            self.body[i] = self.body[i - 1];
        }
        
        self.body[0] = (x, y);
    }
    
    fn grow(&mut self) {
        if self.length < MAX_SNAKE_LENGTH {
            self.body[self.length] = self.body[self.length - 1];
            self.length += 1;
        }
    }
}

// Game state
struct GameState {
    snake: Snake,
    direction: Direction,
    next_direction: Direction,
    food_x: usize,
    food_y: usize,
    score: u16,
    game_over: bool,
    timer: u32,
}

impl GameState {
    fn new() -> Self {
        let center_x = GRID_WIDTH / 2;
        let center_y = GRID_HEIGHT / 2;
        
        GameState {
            snake: Snake::new(center_x, center_y, INITIAL_SNAKE_LENGTH),
            direction: Direction::Up,
            next_direction: Direction::Up,
            food_x: center_x + 5,
            food_y: center_y,
            score: 0,
            game_over: false,
            timer: 0,
        }
    }
    
    // Generate new food position
    fn generate_food(&mut self) {

    self.timer = self.timer.wrapping_add(1);
    
    // Mechanism to avoid placing food on snake
    for _ in 0..10 {
        let x = (self.timer as usize * 17) % GRID_WIDTH;
        let y = (self.timer as usize * 31) % GRID_HEIGHT;
        
        if !self.snake.contains(x, y) {
            self.food_x = x;
            self.food_y = y;
            return;
        }
        
        self.timer = self.timer.wrapping_add(1);
    }
}

    
    fn update(&mut self) -> bool {
        if self.game_over {
            return false;
        }
        
        self.direction = self.next_direction;
        
        let (head_x, head_y) = self.snake.head();
        let new_head_x;
        let new_head_y;
        
        match self.direction {
            Direction::Up => {
                new_head_x = head_x;
                new_head_y = if head_y == 0 { GRID_HEIGHT - 1 } else { head_y - 1 };
            },
            Direction::Down => {
                new_head_x = head_x;
                new_head_y = (head_y + 1) % GRID_HEIGHT;
            },
            Direction::Left => {
                new_head_x = if head_x == 0 { GRID_WIDTH - 1 } else { head_x - 1 };
                new_head_y = head_y;
            },
            Direction::Right => {
                new_head_x = (head_x + 1) % GRID_WIDTH;
                new_head_y = head_y;
            },
        }
        
        // Cllision check with itself
        if self.snake.contains(new_head_x, new_head_y) {
            self.game_over = true;
            return false;
        }
        
        let ate_food = new_head_x == self.food_x && new_head_y == self.food_y;
        
        self.snake.push_head(new_head_x, new_head_y);
        
        if ate_food {
            self.score += 1;
            self.snake.grow();
            self.generate_food();
        }
        
        true
    }
    
    // 180 degree turns prevention
    fn set_direction(&mut self, new_direction: Direction) {
        match (self.direction, new_direction) {
            (Direction::Up, Direction::Down) |
            (Direction::Down, Direction::Up) |
            (Direction::Left, Direction::Right) |
            (Direction::Right, Direction::Left) => {
                // Prevent 180 degree turns
            },
            _ => {
                self.next_direction = new_direction;
            }
        }
    }
}

// Helper function to render a grid cell
fn draw_cell<D>(display: &mut D, x: usize, y: usize, color: Rgb565) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let rect = Rectangle::new(
        Point::new(
            (x * GRID_SIZE) as i32, 
            ((y * GRID_SIZE) + SCORE_AREA_HEIGHT) as i32,
        ),
        Size::new(
            GRID_SIZE as u32, 
            GRID_SIZE as u32, 
        ),
    );
    
    let style = PrimitiveStyleBuilder::new()
        .fill_color(color)
        .build();
        
    rect.into_styled(style).draw(display)?; 
    
    Ok(())
}


fn draw_text<D>(
    display: &mut D,
    text: &str,
    x: i32,
    y: i32,
    style: MonoTextStyle<Rgb565>,
) -> Result<Point, D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    Text::with_baseline(text, Point::new(x, y), style, Baseline::Top).draw(display)
}


fn draw_digit<D>(
    display: &mut D,
    digit: u8,
    x: i32,
    y: i32,
    style: MonoTextStyle<Rgb565>,
) -> Result<Point, D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let c = char::from_digit(digit as u32, 10).unwrap_or('0');
    let mut buf = [0u8; 1];
    let s = c.encode_utf8(&mut buf);
    Text::with_baseline(s, Point::new(x, y), style, Baseline::Top).draw(display)
}



fn draw_number<D>(
    display: &mut D,
    value: u16,
    x: i32,
    y: i32,
    text_style: MonoTextStyle<Rgb565>,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let _ = draw_text(display, "Score: ", x, y, text_style)?;

    let mut num = value;
    let mut digits = [0u8; 5];
    let mut digit_count = 0;

    if num == 0 {
        digits[0] = 0;
        digit_count = 1;
    } else {
        while num > 0 {
            digits[digit_count] = (num % 10) as u8;
            num /= 10;
            digit_count += 1;
        }
    }

    let digit_width = 10;
    let label_width = 60;

    for i in 0..digit_count {
        let digit_pos = x + label_width + (i as i32 * digit_width);
        let _ = draw_digit(display, digits[digit_count - 1 - i], digit_pos, y, text_style)?;
    }

    Ok(())
}


#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    // Key bindings
    let mut btn_up = Input::new(p.PIN_3, Pull::Down);     // Up
    let mut btn_down = Input::new(p.PIN_4, Pull::Down);   // Down
    let mut btn_left = Input::new(p.PIN_2, Pull::Down);   // Left
    let mut btn_right = Input::new(p.PIN_5, Pull::Down);  // Right

    // SPI pins
    let miso = p.PIN_16;
    let mosi = p.PIN_19;
    let sck = p.PIN_18;
    let cs_pin = p.PIN_17;
    let dc_pin = p.PIN_15;
    let reset_pin = p.PIN_14;

    // SPI config
    let mut spi_config = SpiConfig::default();
    spi_config.frequency = 60_000_000;
    info!("SPI frequency: {} Hz", spi_config.frequency);

    spi_config.phase = Phase::CaptureOnSecondTransition;
    spi_config.polarity = Polarity::IdleHigh;
    
    let spi = Spi::new_blocking(p.SPI0, sck, mosi, miso, spi_config);
    
    let spi_bus: Mutex<NoopRawMutex, _> = Mutex::new(RefCell::new(spi));
    
    let screen_cs = Output::new(cs_pin, Level::High);
    let screen_dc = Output::new(dc_pin, Level::Low);
    let mut screen_rst = Output::new(reset_pin, Level::High);
    
    let display_spi = SpiDevice::new(&spi_bus, screen_cs);
    
    let di = SPIInterface::new(display_spi, screen_dc);
    
    let mut delay = Delay;
    
    // Screen reset
    info!("Resetting display");
    screen_rst.set_high();
    Timer::after_millis(5).await;
    screen_rst.set_low();
    Timer::after_millis(20).await;
    screen_rst.set_high();
    Timer::after_millis(150).await;
    
    // Initialising of the display driver
    info!("Creating display driver");
    let mut display = Ili9341::new(
        di,
        screen_rst,
        &mut delay,
        Orientation::Portrait,
        DisplaySize240x320,
    ).unwrap();
    
    // Clear the display
    info!("Clearing display");
    display.clear(Rgb565::BLACK).unwrap();
    
    info!("Display initialized");
    
    // Draw title screen
    let text_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);
    
    draw_text(&mut display, "SNAKE GAME", 50, 100, text_style).unwrap();
    draw_text(&mut display, "Press any button", 30, 150, text_style).unwrap();
    draw_text(&mut display, "to start", 70, 180, text_style).unwrap();
    
    // Wait for input to start the game
    loop {
        if btn_up.is_high() || btn_down.is_high() || btn_left.is_high() || btn_right.is_high() {
            break;
        }
        Timer::after_millis(50).await;
    }
    
    // Clear the screen before starting the game
    display.clear(Rgb565::BLACK).unwrap();
    
    // Initialize game state
    let mut game = GameState::new();
    
    // Score initialization
    let mut last_score = 0;
    draw_number(&mut display, last_score, 5, 5, text_style).unwrap();


    loop {
        // Controls
        if btn_up.is_high() {
            game.set_direction(Direction::Up);
        } else if btn_down.is_high() {
            game.set_direction(Direction::Down);
        } else if btn_left.is_high() {
            game.set_direction(Direction::Left);
        } else if btn_right.is_high() {
            game.set_direction(Direction::Right);
        }
        
        // Update game state
        let updated = game.update();
        
        // Erase tail
        let (tail_x, tail_y) = game.snake.body[game.snake.length - 1];
        draw_cell(&mut display, tail_x, tail_y, Rgb565::BLACK).unwrap();
        
        // Draw new head for the snake
        let (head_x, head_y) = game.snake.head();
        draw_cell(&mut display, head_x, head_y, Rgb565::GREEN).unwrap();
        
        // Draw the food
        draw_cell(&mut display, game.food_x, game.food_y, Rgb565::RED).unwrap();
        
        // Draw the score
        if game.score != last_score {
            draw_number(&mut display, last_score, 5, 5, MonoTextStyle::new(&FONT_10X20, Rgb565::BLACK)).unwrap();
        
            draw_number(&mut display, game.score, 5, 5, text_style).unwrap();
        
            last_score = game.score;
        }
        
        
        // Game over
        if game.game_over {
            display.clear(Rgb565::BLACK).unwrap();
            
            draw_text(&mut display, "GAME OVER", 50, 100, text_style).unwrap();
            draw_text(&mut display, "Score:", 70, 150, text_style).unwrap();
            
            // Draw the score
            let score_x = 140;
            let mut score_val = game.score;
            
            if score_val == 0 {
                draw_digit(&mut display, 0, score_x, 150, text_style).unwrap();
            } else {
                let mut digit_pos = 0;
                while score_val > 0 {
                    let digit = (score_val % 10) as u8;
                    draw_digit(&mut display, digit, score_x - (digit_pos * 10), 150, text_style).unwrap();
                    score_val /= 10;
                    digit_pos += 1;
                }
            }
            
            draw_text(&mut display, "Press any button", 30, 200, text_style).unwrap();
            draw_text(&mut display, "to restart", 70, 230, text_style).unwrap();
            
            // Wait for button press to restart
            while !btn_up.is_high() && !btn_down.is_high() && 
                  !btn_left.is_high() && !btn_right.is_high() {
                Timer::after_millis(50).await;
            }
            
            // Reset game state
            game = GameState::new();
            display.clear(Rgb565::BLACK).unwrap();
            
            Timer::after_millis(200).await;
        }
        
        // Control game speed
        Timer::after_millis(200).await;
    }
}
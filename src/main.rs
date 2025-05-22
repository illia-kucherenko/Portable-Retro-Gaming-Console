#![no_std]
#![no_main]

use core::cell::RefCell;
use defmt::*;
use display_interface_spi::SPIInterface;
use embassy_embedded_hal::shared_bus::blocking::spi::SpiDevice;
use embassy_executor::Spawner;
use embassy_rp::gpio::{Input, Pull};
use embassy_rp::{
    gpio::{Level, Output},
    spi::{Config as SpiConfig, Phase, Polarity, Spi},
};
use embassy_sync::blocking_mutex::{Mutex, raw::NoopRawMutex};
use embassy_time::{Delay, Timer};
use embedded_graphics::{
    mono_font::{MonoTextStyle, ascii::FONT_10X20},
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{PrimitiveStyleBuilder, Rectangle},
    text::{Baseline, Text},
};
use ili9341::{DisplaySize240x320, Ili9341, Orientation};
use panic_probe as _;
use {defmt_rtt as _, embassy_rp as _};

// ========== SNAKE GAME ==========
// Game constants
const GRID_SIZE: usize = 16;
const SCORE_AREA_HEIGHT: usize = 40;
const GAME_AREA_HEIGHT: usize = 320 - SCORE_AREA_HEIGHT;
const GRID_WIDTH: usize = 240 / GRID_SIZE;
const GRID_HEIGHT: usize = GAME_AREA_HEIGHT / GRID_SIZE;
const INITIAL_SNAKE_LENGTH: usize = 3;
const MAX_SNAKE_LENGTH: usize = 100;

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

    fn generate_food(&mut self) {
        self.timer = self.timer.wrapping_add(1);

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
                new_head_y = if head_y == 0 {
                    GRID_HEIGHT - 1
                } else {
                    head_y - 1
                };
            }
            Direction::Down => {
                new_head_x = head_x;
                new_head_y = (head_y + 1) % GRID_HEIGHT;
            }
            Direction::Left => {
                new_head_x = if head_x == 0 {
                    GRID_WIDTH - 1
                } else {
                    head_x - 1
                };
                new_head_y = head_y;
            }
            Direction::Right => {
                new_head_x = (head_x + 1) % GRID_WIDTH;
                new_head_y = head_y;
            }
        }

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

    fn set_direction(&mut self, new_direction: Direction) {
        match (self.direction, new_direction) {
            (Direction::Up, Direction::Down)
            | (Direction::Down, Direction::Up)
            | (Direction::Left, Direction::Right)
            | (Direction::Right, Direction::Left) => {
                // Prevent 180 degree turns
            }
            _ => {
                self.next_direction = new_direction;
            }
        }
    }
}

// ========== TETRIS GAME ==========

const TETRIS_WIDTH: usize = GRID_WIDTH;
const TETRIS_HEIGHT: usize = GRID_HEIGHT;

#[derive(Copy, Clone)]
enum TetrominoType {
    I,
    O,
    T,
    S,
    Z,
    J,
    L,
}

const TETROMINO_SHAPES: [[[u8; 4]; 4]; 7] = [
    // I
    [[0, 0, 0, 0], [1, 1, 1, 1], [0, 0, 0, 0], [0, 0, 0, 0]],
    // O
    [[0, 1, 1, 0], [0, 1, 1, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
    // T
    [[0, 1, 0, 0], [1, 1, 1, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
    // S
    [[0, 1, 1, 0], [1, 1, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
    // Z
    [[1, 1, 0, 0], [0, 1, 1, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
    // J
    [[1, 0, 0, 0], [1, 1, 1, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
    // L
    [[0, 0, 1, 0], [1, 1, 1, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
];

fn tetris_color(t: TetrominoType) -> Rgb565 {
    match t {
        TetrominoType::I => Rgb565::CYAN,
        TetrominoType::O => Rgb565::YELLOW,
        TetrominoType::T => Rgb565::MAGENTA,
        TetrominoType::S => Rgb565::GREEN,
        TetrominoType::Z => Rgb565::RED,
        TetrominoType::J => Rgb565::BLUE,
        TetrominoType::L => Rgb565::WHITE,
    }
}

struct Tetromino {
    kind: TetrominoType,
    rotation: u8,
    x: i32,
    y: i32,
}

impl Tetromino {
    fn new(kind: TetrominoType) -> Self {
        Tetromino {
            kind,
            rotation: 0,
            x: (TETRIS_WIDTH / 2 - 2) as i32,
            y: 0,
        }
    }

    fn shape(&self) -> [[u8; 4]; 4] {
        let mut shape = TETROMINO_SHAPES[self.kind as usize];
        for _ in 0..self.rotation {
            shape = rotate_shape(shape);
        }
        shape
    }
}

fn rotate_shape(shape: [[u8; 4]; 4]) -> [[u8; 4]; 4] {
    let mut new_shape = [[0u8; 4]; 4];
    for y in 0..4 {
        for x in 0..4 {
            new_shape[x][3 - y] = shape[y][x];
        }
    }
    new_shape
}

struct TetrisState {
    field: [[Option<TetrominoType>; TETRIS_WIDTH]; TETRIS_HEIGHT],
    current: Tetromino,
    next: TetrominoType,
    score: u16,
    game_over: bool,
}

impl TetrisState {
    fn new() -> Self {
        let first = TetrominoType::I;
        let next = TetrominoType::O;
        TetrisState {
            field: [[None; TETRIS_WIDTH]; TETRIS_HEIGHT],
            current: Tetromino::new(first),
            next,
            score: 0,
            game_over: false,
        }
    }

    fn spawn(&mut self) {
        self.current = Tetromino::new(self.next);
        self.next = next_tetromino(self.next, self.score);
        self.current.x = (TETRIS_WIDTH / 2 - 2) as i32;
        self.current.y = 0;
        if self.collides(self.current.x, self.current.y, self.current.rotation) {
            self.game_over = true;
        }
    }

    fn collides(&self, x: i32, y: i32, rotation: u8) -> bool {
        let mut shape = TETROMINO_SHAPES[self.current.kind as usize];
        for _ in 0..rotation {
            shape = rotate_shape(shape);
        }
        for dy in 0..4 {
            for dx in 0..4 {
                if shape[dy][dx] == 0 {
                    continue;
                }
                let nx = x + dx as i32;
                let ny = y + dy as i32;
                if nx < 0 || nx >= TETRIS_WIDTH as i32 || ny >= TETRIS_HEIGHT as i32 {
                    return true;
                }
                if ny >= 0 && self.field[ny as usize][nx as usize].is_some() {
                    return true;
                }
            }
        }
        false
    }

    fn lock_piece(&mut self) {
        let shape = self.current.shape();
        for dy in 0..4 {
            for dx in 0..4 {
                if shape[dy][dx] == 0 {
                    continue;
                }
                let nx = self.current.x + dx as i32;
                let ny = self.current.y + dy as i32;
                if nx >= 0 && nx < TETRIS_WIDTH as i32 && ny >= 0 && ny < TETRIS_HEIGHT as i32 {
                    self.field[ny as usize][nx as usize] = Some(self.current.kind);
                }
            }
        }
        self.clear_lines();
        self.spawn();
    }

    fn clear_lines(&mut self) {
        let mut new_field = [[None; TETRIS_WIDTH]; TETRIS_HEIGHT];
        let mut new_row = TETRIS_HEIGHT as i32 - 1;
        let mut lines = 0;
        for y in (0..TETRIS_HEIGHT).rev() {
            if self.field[y].iter().all(|&cell| cell.is_some()) {
                lines += 1;
                continue;
            }
            new_field[new_row as usize] = self.field[y];
            new_row -= 1;
        }
        self.score += lines * 10;
        self.field = new_field;
    }

    fn move_left(&mut self) {
        if !self.collides(self.current.x - 1, self.current.y, self.current.rotation) {
            self.current.x -= 1;
        }
    }

    fn move_right(&mut self) {
        if !self.collides(self.current.x + 1, self.current.y, self.current.rotation) {
            self.current.x += 1;
        }
    }

    fn rotate(&mut self) {
        let new_rot = (self.current.rotation + 1) % 4;
        if !self.collides(self.current.x, self.current.y, new_rot) {
            self.current.rotation = new_rot;
        }
    }

    fn soft_drop(&mut self) -> bool {
        if !self.collides(self.current.x, self.current.y + 1, self.current.rotation) {
            self.current.y += 1;
            true
        } else {
            false
        }
    }

    fn hard_drop(&mut self) {
        while self.soft_drop() {}
        self.lock_piece();
    }

    fn update(&mut self) {
        if !self.soft_drop() {
            self.lock_piece();
        }
    }

    fn draw<D: DrawTarget<Color = Rgb565>>(&self, display: &mut D) {
        let bg = Rgb565::BLACK;
        let cell_size = GRID_SIZE as i32;
        let offset_x = 0;
        let offset_y = SCORE_AREA_HEIGHT as i32;

        // Draw background
        let rect = Rectangle::new(
            Point::new(offset_x, offset_y),
            Size::new(
                (TETRIS_WIDTH as u32 * cell_size as u32),
                (TETRIS_HEIGHT as u32 * cell_size as u32),
            ),
        );
        let style = PrimitiveStyleBuilder::new().fill_color(bg).build();
        rect.into_styled(style).draw(display).ok();

        // Draw locked blocks
        for y in 0..TETRIS_HEIGHT {
            for x in 0..TETRIS_WIDTH {
                if let Some(kind) = self.field[y][x] {
                    let color = tetris_color(kind);
                    let rect = Rectangle::new(
                        Point::new(
                            offset_x + x as i32 * cell_size,
                            offset_y + y as i32 * cell_size,
                        ),
                        Size::new(cell_size as u32, cell_size as u32),
                    );
                    let style = PrimitiveStyleBuilder::new().fill_color(color).build();
                    rect.into_styled(style).draw(display).ok();
                }
            }
        }

        // Draw current piece
        let shape = self.current.shape();
        let color = tetris_color(self.current.kind);
        for dy in 0..4 {
            for dx in 0..4 {
                if shape[dy][dx] == 0 {
                    continue;
                }
                let nx = self.current.x + dx as i32;
                let ny = self.current.y + dy as i32;
                if nx >= 0 && nx < TETRIS_WIDTH as i32 && ny >= 0 && ny < TETRIS_HEIGHT as i32 {
                    let rect = Rectangle::new(
                        Point::new(offset_x + nx * cell_size, offset_y + ny * cell_size),
                        Size::new(cell_size as u32, cell_size as u32),
                    );
                    let style = PrimitiveStyleBuilder::new().fill_color(color).build();
                    rect.into_styled(style).draw(display).ok();
                }
            }
        }

        // Draw score
        let text_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);
        let _ = draw_number(display, self.score, 5, 5, text_style);
    }

    /// Draws only the tetromino at the given position (erase = true draws black)
    fn draw_tetromino_at<D: DrawTarget<Color = Rgb565>>(
        &self,
        display: &mut D,
        x: i32,
        y: i32,
        rotation: u8,
        erase: bool,
    ) {
        let shape = {
            let mut s = TETROMINO_SHAPES[self.current.kind as usize];
            for _ in 0..rotation {
                s = rotate_shape(s);
            }
            s
        };
        let color = if erase {
            Rgb565::BLACK
        } else {
            tetris_color(self.current.kind)
        };
        let cell_size = GRID_SIZE as i32;
        let offset_x = 0;
        let offset_y = SCORE_AREA_HEIGHT as i32;

        for dy in 0..4 {
            for dx in 0..4 {
                if shape[dy][dx] == 0 {
                    continue;
                }
                let nx = x + dx as i32;
                let ny = y + dy as i32;
                if nx >= 0 && nx < TETRIS_WIDTH as i32 && ny >= 0 && ny < TETRIS_HEIGHT as i32 {
                    let rect = Rectangle::new(
                        Point::new(offset_x + nx * cell_size, offset_y + ny * cell_size),
                        Size::new(cell_size as u32, cell_size as u32),
                    );
                    let style = PrimitiveStyleBuilder::new().fill_color(color).build();
                    rect.into_styled(style).draw(display).ok();
                }
            }
        }
    }

    /// Redraws the playfield in a 4x4 region at (x, y)
    fn redraw_playfield_region<D: DrawTarget<Color = Rgb565>>(
        &self,
        display: &mut D,
        x: i32,
        y: i32,
    ) {
        let cell_size = GRID_SIZE as i32;
        let offset_x = 0;
        let offset_y = SCORE_AREA_HEIGHT as i32;

        for dy in 0..4 {
            for dx in 0..4 {
                let nx = x + dx;
                let ny = y + dy;
                if nx >= 0 && nx < TETRIS_WIDTH as i32 && ny >= 0 && ny < TETRIS_HEIGHT as i32 {
                    let color = if let Some(kind) = self.field[ny as usize][nx as usize] {
                        tetris_color(kind)
                    } else {
                        Rgb565::BLACK
                    };
                    let rect = Rectangle::new(
                        Point::new(offset_x + nx * cell_size, offset_y + ny * cell_size),
                        Size::new(cell_size as u32, cell_size as u32),
                    );
                    let style = PrimitiveStyleBuilder::new().fill_color(color).build();
                    rect.into_styled(style).draw(display).ok();
                }
            }
        }
    }
}

fn next_tetromino(last: TetrominoType, score: u16) -> TetrominoType {
    // Simple pseudo-random: cycle through types based on score
    let idx = ((last as u8 + score as u8 + 1) % 7) as usize;
    match idx {
        0 => TetrominoType::I,
        1 => TetrominoType::O,
        2 => TetrominoType::T,
        3 => TetrominoType::S,
        4 => TetrominoType::Z,
        5 => TetrominoType::J,
        _ => TetrominoType::L,
    }
}

// ========== MENU SYSTEM ==========
const MENU_ITEMS: &[&str] = &["Snake Game", "Tetris (Beta)", "Pong (Coming Soon)"];

#[derive(Copy, Clone, PartialEq)]
enum GameSelection {
    Snake,
    Tetris,
    Pong,
}

#[derive(Copy, Clone, PartialEq)]
enum AppState {
    Menu,
    InGame(GameSelection),
}

struct MenuState {
    selected_index: usize,
    total_items: usize,
}

impl MenuState {
    fn new() -> Self {
        MenuState {
            selected_index: 0,
            total_items: MENU_ITEMS.len(),
        }
    }

    fn move_up(&mut self) {
        if self.selected_index > 0 {
            self.selected_index -= 1;
        } else {
            self.selected_index = self.total_items - 1;
        }
    }

    fn move_down(&mut self) {
        if self.selected_index < self.total_items - 1 {
            self.selected_index += 1;
        } else {
            self.selected_index = 0;
        }
    }

    fn get_selected_game(&self) -> GameSelection {
        match self.selected_index {
            0 => GameSelection::Snake,
            1 => GameSelection::Tetris,
            2 => GameSelection::Pong,
            _ => GameSelection::Snake,
        }
    }
}

// ========== DRAWING FUNCTIONS ==========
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
        let _ = draw_digit(
            display,
            digits[digit_count - 1 - i],
            digit_pos,
            y,
            text_style,
        )?;
    }

    Ok(())
}

fn draw_cell<D>(display: &mut D, x: usize, y: usize, color: Rgb565) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let rect = Rectangle::new(
        Point::new(
            (x * GRID_SIZE) as i32,
            ((y * GRID_SIZE) + SCORE_AREA_HEIGHT) as i32,
        ),
        Size::new(GRID_SIZE as u32, GRID_SIZE as u32),
    );

    let style = PrimitiveStyleBuilder::new().fill_color(color).build();

    rect.into_styled(style).draw(display)?;

    Ok(())
}

fn draw_menu<D>(display: &mut D, menu: &MenuState) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let normal_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);
    let selected_style = MonoTextStyle::new(&FONT_10X20, Rgb565::YELLOW);

    display.clear(Rgb565::BLACK)?;

    draw_text(display, "GAME MENU", 60, 50, normal_style)?;

    for (i, item) in MENU_ITEMS.iter().enumerate() {
        let y_pos = 120 + (i as i32 * 40);
        let style = if i == menu.selected_index {
            selected_style
        } else {
            normal_style
        };

        if i == menu.selected_index {
            draw_text(display, ">", 20, y_pos, selected_style)?;
        }

        draw_text(display, item, 40, y_pos, style)?;
    }

    draw_text(
        display,
        "UP/DOWN: Navigate",
        20,
        260,
        MonoTextStyle::new(&FONT_10X20, Rgb565::CYAN),
    )?;
    draw_text(
        display,
        "RIGHT: Select",
        20,
        280,
        MonoTextStyle::new(&FONT_10X20, Rgb565::CYAN),
    )?;
    draw_text(
        display,
        "LEFT: Back",
        20,
        300,
        MonoTextStyle::new(&FONT_10X20, Rgb565::CYAN),
    )?;

    Ok(())
}

fn show_coming_soon<D>(display: &mut D, game_name: &str) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let text_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);

    display.clear(Rgb565::BLACK)?;

    draw_text(display, game_name, 60, 100, text_style)?;
    draw_text(
        display,
        "Coming Soon!",
        50,
        140,
        MonoTextStyle::new(&FONT_10X20, Rgb565::YELLOW),
    )?;
    draw_text(display, "Press LEFT to", 50, 200, text_style)?;
    draw_text(display, "return to menu", 45, 230, text_style)?;

    Ok(())
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    info!("Starting Game Menu System");

    // Button setup
    let mut btn_up = Input::new(p.PIN_3, Pull::Down);
    let mut btn_down = Input::new(p.PIN_4, Pull::Down);
    let mut btn_left = Input::new(p.PIN_2, Pull::Down);
    let mut btn_right = Input::new(p.PIN_5, Pull::Down);

    // SPI and display setup (same as your original code)
    let miso = p.PIN_16;
    let mosi = p.PIN_19;
    let sck = p.PIN_18;
    let cs_pin = p.PIN_17;
    let dc_pin = p.PIN_15;
    let reset_pin = p.PIN_14;

    let mut spi_config = SpiConfig::default();
    spi_config.frequency = 60_000_000;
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

    // Display reset
    screen_rst.set_high();
    Timer::after_millis(5).await;
    screen_rst.set_low();
    Timer::after_millis(20).await;
    screen_rst.set_high();
    Timer::after_millis(150).await;

    let mut display = Ili9341::new(
        di,
        screen_rst,
        &mut delay,
        Orientation::Portrait,
        DisplaySize240x320,
    )
    .unwrap();

    // Application state
    let mut app_state = AppState::Menu;
    let mut menu = MenuState::new();
    let mut last_button_state = (false, false, false, false);

    // Main loop
    loop {
        match app_state {
            AppState::Menu => {
                draw_menu(&mut display, &menu).unwrap();

                loop {
                    let current_buttons = (
                        btn_up.is_high(),
                        btn_down.is_high(),
                        btn_left.is_high(),
                        btn_right.is_high(),
                    );

                    if current_buttons.0 && !last_button_state.0 {
                        menu.move_up();
                        break;
                    } else if current_buttons.1 && !last_button_state.1 {
                        menu.move_down();
                        break;
                    } else if current_buttons.3 && !last_button_state.3 {
                        app_state = AppState::InGame(menu.get_selected_game());
                        break;
                    }

                    last_button_state = current_buttons;
                    Timer::after_millis(50).await;
                }
            }

            AppState::InGame(GameSelection::Snake) => {
                // Run the complete snake game
                display.clear(Rgb565::BLACK).unwrap();

                let text_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);

                draw_text(&mut display, "SNAKE GAME", 50, 100, text_style).unwrap();
                draw_text(&mut display, "Press any button", 30, 150, text_style).unwrap();
                draw_text(&mut display, "to start", 70, 180, text_style).unwrap();
                draw_text(
                    &mut display,
                    "LEFT exits to menu",
                    25,
                    220,
                    MonoTextStyle::new(&FONT_10X20, Rgb565::CYAN),
                )
                .unwrap();

                // Wait for input
                loop {
                    if btn_up.is_high()
                        || btn_down.is_high()
                        || btn_left.is_high()
                        || btn_right.is_high()
                    {
                        if btn_left.is_high() {
                            app_state = AppState::Menu;
                            break;
                        } else {
                            break;
                        }
                    }
                    Timer::after_millis(50).await;
                }

                if let AppState::Menu = app_state {
                    continue;
                }

                display.clear(Rgb565::BLACK).unwrap();

                let mut game = GameState::new();
                let mut last_score = 0;
                draw_number(&mut display, last_score, 5, 5, text_style).unwrap();

                let mut lr_hold_counter = 0u32;

                // Snake game loop
                loop {
                    if btn_left.is_high() && btn_right.is_high() {
                        lr_hold_counter += 1;
                        if lr_hold_counter > 25 {
                            app_state = AppState::Menu;
                            break;
                        }
                    } else {
                        lr_hold_counter = 0;
                    }

                    if btn_up.is_high() {
                        game.set_direction(Direction::Up);
                    } else if btn_down.is_high() {
                        game.set_direction(Direction::Down);
                    } else if btn_right.is_high() {
                        game.set_direction(Direction::Right);
                    } else if btn_left.is_high() {
                        game.set_direction(Direction::Left);
                    }

                    let updated = game.update();

                    let (tail_x, tail_y) = game.snake.body[game.snake.length - 1];
                    draw_cell(&mut display, tail_x, tail_y, Rgb565::BLACK).unwrap();

                    let (head_x, head_y) = game.snake.head();
                    draw_cell(&mut display, head_x, head_y, Rgb565::GREEN).unwrap();

                    draw_cell(&mut display, game.food_x, game.food_y, Rgb565::RED).unwrap();

                    if game.score != last_score {
                        draw_number(
                            &mut display,
                            last_score,
                            5,
                            5,
                            MonoTextStyle::new(&FONT_10X20, Rgb565::BLACK),
                        )
                        .unwrap();
                        draw_number(&mut display, game.score, 5, 5, text_style).unwrap();
                        last_score = game.score;
                    }

                    if game.game_over {
                        display.clear(Rgb565::BLACK).unwrap();

                        draw_text(&mut display, "GAME OVER", 50, 100, text_style).unwrap();
                        draw_text(&mut display, "Score:", 70, 150, text_style).unwrap();

                        let score_x = 140;
                        let mut score_val = game.score;

                        if score_val == 0 {
                            draw_digit(&mut display, 0, score_x, 150, text_style).unwrap();
                        } else {
                            let mut digit_pos = 0;
                            while score_val > 0 {
                                let digit = (score_val % 10) as u8;
                                draw_digit(
                                    &mut display,
                                    digit,
                                    score_x - (digit_pos * 10),
                                    150,
                                    text_style,
                                )
                                .unwrap();
                                score_val /= 10;
                                digit_pos += 1;
                            }
                        }

                        draw_text(&mut display, "RIGHT: Restart", 50, 200, text_style).unwrap();
                        draw_text(&mut display, "LEFT: Menu", 60, 230, text_style).unwrap();

                        loop {
                            if btn_left.is_high() {
                                app_state = AppState::Menu;
                                break;
                            } else if btn_right.is_high() {
                                game = GameState::new();
                                display.clear(Rgb565::BLACK).unwrap();
                                last_score = 0;
                                draw_number(&mut display, last_score, 5, 5, text_style).unwrap();
                                Timer::after_millis(200).await;
                                break;
                            }
                            Timer::after_millis(50).await;
                        }

                        if let AppState::Menu = app_state {
                            break;
                        }
                    }

                    Timer::after_millis(200).await;
                }
            }

            AppState::InGame(GameSelection::Tetris) => {
                display.clear(Rgb565::BLACK).unwrap();
                let text_style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);

                draw_text(&mut display, "TETRIS", 80, 100, text_style).unwrap();
                draw_text(&mut display, "Press any button", 30, 150, text_style).unwrap();
                draw_text(&mut display, "to start", 70, 180, text_style).unwrap();
                draw_text(
                    &mut display,
                    "LEFT exits to menu (hold)",
                    25,
                    220,
                    MonoTextStyle::new(&FONT_10X20, Rgb565::CYAN),
                )
                .unwrap();

                // Wait for input
                loop {
                    if btn_up.is_high()
                        || btn_down.is_high()
                        || btn_left.is_high()
                        || btn_right.is_high()
                    {
                        break;
                    }
                    Timer::after_millis(50).await;
                }

                display.clear(Rgb565::BLACK).unwrap();

                let mut tetris = TetrisState::new();
                tetris.spawn();
                tetris.draw(&mut display);

                let mut drop_timer = 0u32;
                let mut last_score = tetris.score;

                // Track previous position for optimized redraw
                let mut prev_x = tetris.current.x;
                let mut prev_y = tetris.current.y;
                let mut prev_rot = tetris.current.rotation;

                // For menu long-press detection
                let mut left_hold_counter = 0u32;
                let mut left_repeat_counter = 0u32;

                loop {
                    // Hold both LEFT and RIGHT to exit to menu
                    if btn_left.is_high() && btn_right.is_high() {
                        left_hold_counter += 1;
                        if left_hold_counter > 25 {
                            app_state = AppState::Menu;
                            break;
                        }
                    } else {
                        // LEFT button repeat logic
                        if btn_left.is_high() && !btn_right.is_high() {
                            left_hold_counter = 0;
                            left_repeat_counter += 1;
                            // Move immediately, then after a delay, move every 4 frames
                            if left_repeat_counter == 1
                                || left_repeat_counter > 10 && (left_repeat_counter % 4 == 0)
                            {
                                let new_x = tetris.current.x - 1;
                                if !tetris.collides(
                                    new_x,
                                    tetris.current.y,
                                    tetris.current.rotation,
                                ) {
                                    // Erase old
                                    tetris.draw_tetromino_at(
                                        &mut display,
                                        prev_x,
                                        prev_y,
                                        prev_rot,
                                        true,
                                    );
                                    tetris.current.x = new_x;
                                    // Draw new
                                    tetris.draw_tetromino_at(
                                        &mut display,
                                        tetris.current.x,
                                        tetris.current.y,
                                        tetris.current.rotation,
                                        false,
                                    );
                                    prev_x = tetris.current.x;
                                    prev_y = tetris.current.y;
                                    prev_rot = tetris.current.rotation;
                                }
                            }
                        } else {
                            left_repeat_counter = 0;
                            left_hold_counter = 0;
                        }
                    }

                    let mut moved = false;
                    let mut new_x = tetris.current.x;
                    let mut new_y = tetris.current.y;
                    let mut new_rot = tetris.current.rotation;

                    // Controls: DOWN = rotate, UP = soft drop, RIGHT = move right
                    if btn_down.is_high() {
                        new_rot = (tetris.current.rotation + 1) % 4;
                        moved = true;
                    } else if btn_right.is_high() {
                        new_x += 1;
                        moved = true;
                    } else if btn_up.is_high() {
                        new_y += 1;
                        moved = true;
                    }

                    // Only move if not colliding
                    if moved {
                        // Erase old piece
                        tetris.draw_tetromino_at(&mut display, prev_x, prev_y, prev_rot, true);

                        // Try move/rotate
                        if !tetris.collides(new_x, new_y, new_rot) {
                            tetris.current.x = new_x;
                            tetris.current.y = new_y;
                            tetris.current.rotation = new_rot;
                        }

                        // Draw new piece
                        tetris.draw_tetromino_at(
                            &mut display,
                            tetris.current.x,
                            tetris.current.y,
                            tetris.current.rotation,
                            false,
                        );

                        prev_x = tetris.current.x;
                        prev_y = tetris.current.y;
                        prev_rot = tetris.current.rotation;

                        Timer::after_millis(120).await;
                    }

                    // Gravity drop
                    if drop_timer >= 10 {
                        // Erase old piece
                        tetris.draw_tetromino_at(&mut display, prev_x, prev_y, prev_rot, true);

                        let mut locked = false;
                        let landed_x = tetris.current.x;
                        let landed_y = tetris.current.y;
                        let landed_rot = tetris.current.rotation;

                        if !tetris.collides(
                            tetris.current.x,
                            tetris.current.y + 1,
                            tetris.current.rotation,
                        ) {
                            tetris.current.y += 1;
                        } else {
                            tetris.lock_piece();
                            locked = true;
                        }

                        // Draw new piece
                        tetris.draw_tetromino_at(
                            &mut display,
                            tetris.current.x,
                            tetris.current.y,
                            tetris.current.rotation,
                            false,
                        );

                        prev_x = tetris.current.x;
                        prev_y = tetris.current.y;
                        prev_rot = tetris.current.rotation;

                        // Redraw the region where the last piece landed
                        if locked {
                            tetris.redraw_playfield_region(&mut display, landed_x, landed_y);
                        }

                        drop_timer = 0;
                    }

                    // Redraw score only if changed
                    if tetris.score != last_score {
                        draw_number(
                            &mut display,
                            last_score,
                            5,
                            5,
                            MonoTextStyle::new(&FONT_10X20, Rgb565::BLACK),
                        )
                        .unwrap();
                        draw_number(
                            &mut display,
                            tetris.score,
                            5,
                            5,
                            MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE),
                        )
                        .unwrap();
                        last_score = tetris.score;
                    }

                    if tetris.game_over {
                        display.clear(Rgb565::BLACK).unwrap();
                        draw_text(&mut display, "GAME OVER", 50, 100, text_style).unwrap();
                        draw_text(&mut display, "Score:", 70, 150, text_style).unwrap();
                        let _ = draw_number(&mut display, tetris.score, 140, 150, text_style);
                        draw_text(&mut display, "RIGHT: Restart", 50, 200, text_style).unwrap();
                        draw_text(&mut display, "LEFT: Menu", 60, 230, text_style).unwrap();

                        loop {
                            if btn_left.is_high() {
                                app_state = AppState::Menu;
                                break;
                            } else if btn_right.is_high() {
                                tetris = TetrisState::new();
                                tetris.spawn();
                                display.clear(Rgb565::BLACK).unwrap();
                                tetris.draw(&mut display);
                                prev_x = tetris.current.x;
                                prev_y = tetris.current.y;
                                prev_rot = tetris.current.rotation;
                                Timer::after_millis(200).await;
                                break;
                            }
                            Timer::after_millis(50).await;
                        }
                        if let AppState::Menu = app_state {
                            break;
                        }
                    }

                    drop_timer += 1;
                    Timer::after_millis(40).await;
                }
            }

            AppState::InGame(GameSelection::Pong) => {
                show_coming_soon(&mut display, "PONG").unwrap();

                loop {
                    if btn_left.is_high() {
                        app_state = AppState::Menu;
                        Timer::after_millis(200).await;
                        break;
                    }
                    Timer::after_millis(50).await;
                }
            }
        }

        Timer::after_millis(50).await;
    }
}

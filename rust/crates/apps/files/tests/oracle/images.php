<?php

// Writes images.json: what PHP's GD (`imagecreatefromstring()`, as
// PhabricatorFile::updateDimensions() calls it) makes of generated PNG,
// GIF and JPEG files, well formed and broken in the ways libpng, GD and
// libjpeg check, for
// tests/image_oracle.rs. Run it in the PHP container (bundled GD, libpng
// 1.6), from the repository root:
//
//   docker exec -i <php container> php < rust/crates/apps/files/tests/oracle/images.php \
//     > rust/crates/apps/files/tests/oracle/images.json

function png_chunk($name, $body) {
  return pack('N', strlen($body)).$name.$body.
    pack('N', crc32($name.$body));
}

function png_ihdr($w, $h, $depth, $color, $interlace = 0) {
  return png_chunk('IHDR', pack('NNCCCCC', $w, $h, $depth, $color, 0, 0,
    $interlace));
}

function png_channels($color) {
  switch ($color) {
    case 2: return 3;
    case 4: return 2;
    case 6: return 4;
    default: return 1;
  }
}

// The filtered rows of an image (filter type `$filter` on every row),
// with deterministic pixels.
function png_rows($w, $h, $depth, $color, $interlace, $filter = 0) {
  $bpp = png_channels($color) * $depth;
  $passes = array(array(0, 0, 1, 1));
  if ($interlace) {
    $passes = array(
      array(0, 0, 8, 8), array(4, 0, 8, 8), array(0, 4, 4, 8),
      array(2, 0, 4, 4), array(0, 2, 2, 4), array(1, 0, 2, 2),
      array(0, 1, 1, 2));
  }
  $out = '';
  $seed = 7;
  foreach ($passes as $pass) {
    list($x0, $y0, $dx, $dy) = $pass;
    $pw = $w > $x0 ? intdiv($w - $x0 + $dx - 1, $dx) : 0;
    $ph = $h > $y0 ? intdiv($h - $y0 + $dy - 1, $dy) : 0;
    if (!$pw || !$ph) {
      continue;
    }
    $len = intdiv($pw * $bpp + 7, 8);
    for ($y = 0; $y < $ph; $y++) {
      $out .= chr($filter);
      for ($i = 0; $i < $len; $i++) {
        $seed = ($seed * 1103515245 + 12345) & 0x7fffffff;
        // Palette indexes stay within a 2-entry palette.
        $out .= chr($color == 3 ? 0 : ($seed >> 16) & 0xff);
      }
    }
  }
  return $out;
}

function png_file($w, $h, $depth, $color, $options = array()) {
  $interlace = idx($options, 'interlace', 0);
  $idat = idx($options, 'idat');
  if ($idat === null) {
    $rows = idx($options, 'rows');
    if ($rows === null) {
      $rows = png_rows($w, $h, $depth, $color, $interlace,
        idx($options, 'filter', 0));
    }
    $idat = gzcompress($rows, idx($options, 'level', 6));
  }
  $out = "\x89PNG\r\n\x1a\n";
  $out .= idx($options, 'ihdr', png_ihdr($w, $h, $depth, $color, $interlace));
  $out .= idx($options, 'before', '');
  if ($color == 3 && !idx($options, 'no_plte')) {
    $out .= png_chunk('PLTE', "\x00\x00\x00\xff\xff\xff");
  }
  $out .= idx($options, 'before_idat', '');
  $split = idx($options, 'split', 0);
  if ($split) {
    foreach (str_split($idat, $split) as $part) {
      $out .= png_chunk('IDAT', $part);
    }
  } else {
    $out .= png_chunk('IDAT', $idat);
  }
  $out .= idx($options, 'after', '');
  if (!idx($options, 'no_iend')) {
    $out .= png_chunk('IEND', '');
  }
  $out .= idx($options, 'trailer', '');
  return $out;
}

function idx($array, $key, $default = null) {
  return array_key_exists($key, $array) ? $array[$key] : $default;
}

function corrupt($data, $offset, $byte) {
  $data[$offset] = chr($byte);
  return $data;
}

$cases = array();
$depths = array(0 => array(1, 2, 4, 8, 16), 2 => array(8, 16),
  3 => array(1, 2, 4, 8), 4 => array(8, 16), 6 => array(8, 16));
foreach ($depths as $color => $list) {
  foreach ($list as $depth) {
    foreach (array(0, 1) as $interlace) {
      foreach (array(array(1, 1), array(5, 3), array(17, 9)) as $size) {
        list($w, $h) = $size;
        $cases["type $color depth $depth interlace $interlace {$w}x{$h}"] =
          png_file($w, $h, $depth, $color, array('interlace' => $interlace));
      }
    }
  }
}

$good = png_file(20, 10, 8, 6);
foreach (array(0, 1, 2, 3, 4) as $filter) {
  $cases["filter $filter"] = png_file(20, 10, 8, 2, array('filter' => $filter));
}
$cases['bad filter 5'] = png_file(20, 10, 8, 2, array('filter' => 5));
$cases['bad filter 255'] = png_file(20, 10, 8, 2, array('filter' => 255));
$cases['idat split in 7-byte chunks'] = png_file(20, 10, 8, 6,
  array('split' => 7));
$cases['stored deflate'] = png_file(20, 10, 8, 6, array('level' => 0));
$cases['empty IDAT before data'] = png_file(20, 10, 8, 6,
  array('before_idat' => png_chunk('IDAT', '')));
$cases['ancillary chunks'] = png_file(20, 10, 8, 6, array(
  'before' => png_chunk('sRGB', "\x00").png_chunk('gAMA', pack('N', 45455)).
    png_chunk('pHYs', pack('NNC', 5669, 5669, 1)).
    png_chunk('iDOT', str_repeat("\x00", 28)).
    png_chunk('tEXt', "Software\x00test"),
  'after' => png_chunk('tIME', pack('nCCCCC', 2026, 12, 14, 1, 2, 3))));
$cases['private ancillary chunk after IDAT'] = png_file(20, 10, 8, 6,
  array('after' => png_chunk('prVt', 'hello')));
$cases['bad sRGB length'] = png_file(20, 10, 8, 6,
  array('before' => png_chunk('sRGB', "\x00\x01")));
$cases['bad iCCP'] = png_file(20, 10, 8, 6,
  array('before' => png_chunk('iCCP', "name\x00\x00garbage")));
$cases['tRNS before PLTE'] = png_file(4, 4, 8, 3,
  array('before' => png_chunk('tRNS', "\x00")));
$cases['apng chunks'] = png_file(20, 10, 8, 6, array(
  'before' => png_chunk('acTL', pack('NN', 1, 0)),
  'before_idat' => png_chunk('fcTL', pack('NNNNNnnCC', 0, 20, 10, 0, 0, 1,
    10, 0, 0))));
$cases['trailing garbage after IEND'] = png_file(20, 10, 8, 6,
  array('trailer' => 'garbage'));
$cases['chunk after IEND'] = png_file(20, 10, 8, 6,
  array('trailer' => png_chunk('XXXX', 'zz')));
$cases['no IEND'] = png_file(20, 10, 8, 6, array('no_iend' => true));
$cases['truncated in IEND'] = substr($good, 0, strlen($good) - 3);
$cases['truncated in IDAT'] = substr($good, 0, 60);
$cases['truncated header'] = substr($good, 0, 20);
$cases['only the signature'] = "\x89PNG\r\n\x1a\n";
$cases['IHDR bad crc'] = corrupt($good, 29, ord($good[29]) ^ 1);
$cases['IDAT bad crc'] = corrupt($good, strlen($good) - 13,
  ord($good[strlen($good) - 13]) ^ 1);
$cases['IDAT data flipped'] = corrupt($good, 45, ord($good[45]) ^ 0x55);
$cases['ancillary bad crc'] = png_file(20, 10, 8, 6,
  array('before' => substr(png_chunk('tEXt', "a\x00b"), 0, -1)."\x00"));
$cases['IEND bad crc'] = corrupt($good, strlen($good) - 1,
  ord($good[strlen($good) - 1]) ^ 1);
$cases['IEND with data'] = png_file(20, 10, 8, 6,
  array('no_iend' => true, 'after' => png_chunk('IEND', 'x')));
$rows = png_rows(20, 10, 8, 6, 0);
$cases['too little data'] = png_file(20, 10, 8, 6,
  array('rows' => substr($rows, 0, -5)));
$cases['too much data'] = png_file(20, 10, 8, 6,
  array('rows' => $rows.'extra'));
$cases['far too much data'] = png_file(20, 10, 8, 6,
  array('rows' => $rows.str_repeat($rows, 3)));
$cases['zlib bad adler'] = png_file(20, 10, 8, 6,
  array('idat' => substr(gzcompress($rows), 0, -1)."\x00"));
$cases['zlib without adler'] = png_file(20, 10, 8, 6,
  array('idat' => substr(gzcompress($rows), 0, -4)));
$cases['raw deflate'] = png_file(20, 10, 8, 6,
  array('idat' => gzdeflate($rows)));
$cases['zlib then garbage'] = png_file(20, 10, 8, 6,
  array('idat' => gzcompress($rows).'garbage'));
$cases['unknown critical chunk'] = png_file(20, 10, 8, 6,
  array('before' => png_chunk('ABCD', 'x')));
$cases['unknown critical chunk after IDAT'] = png_file(20, 10, 8, 6,
  array('after' => png_chunk('ABCD', 'x')));
$cases['bad chunk name'] = png_file(20, 10, 8, 6,
  array('before' => png_chunk('ab1d', 'x')));
$cases['second IHDR'] = png_file(20, 10, 8, 6,
  array('before' => png_ihdr(20, 10, 8, 6)));
$cases['chunk before IHDR'] = "\x89PNG\r\n\x1a\n".png_chunk('tEXt', "a\x00b").
  substr($good, 8);
$cases['palette image without PLTE'] = png_file(4, 4, 8, 3,
  array('no_plte' => true));
$cases['two PLTE'] = png_file(4, 4, 8, 3,
  array('before_idat' => png_chunk('PLTE', "\x00\x00\x00")));
$cases['PLTE after IDAT'] = png_file(4, 4, 8, 3,
  array('after' => png_chunk('PLTE', "\x00\x00\x00")));
$cases['PLTE of bad length'] = png_file(4, 4, 8, 3, array('no_plte' => true,
  'before' => png_chunk('PLTE', "\x00\x00\x00\x00")));
$cases['PLTE too long for the depth'] = png_file(4, 4, 1, 3,
  array('no_plte' => true,
  'before' => png_chunk('PLTE', str_repeat("\x10\x20\x30", 3))));
$cases['PLTE in a grayscale image'] = png_file(4, 4, 8, 0,
  array('before' => png_chunk('PLTE', "\x00\x00\x00")));
$cases['PLTE in a truecolor image'] = png_file(4, 4, 8, 2,
  array('before' => png_chunk('PLTE', "\x00\x00\x00")));
$cases['IDAT, chunk, IDAT'] = png_file(20, 10, 8, 6, array('split' => 30,
  'idat' => gzcompress($rows)));
$parts = str_split(gzcompress($rows), 40);
$cases['IDAT, chunk, IDAT'] = "\x89PNG\r\n\x1a\n".png_ihdr(20, 10, 8, 6).
  png_chunk('IDAT', $parts[0]).png_chunk('tEXt', "a\x00b").
  png_chunk('IDAT', implode('', array_slice($parts, 1))).png_chunk('IEND', '');
$cases['zero width'] = png_file(0, 10, 8, 6,
  array('ihdr' => png_ihdr(0, 10, 8, 6), 'rows' => str_repeat("\x00", 10)));
$cases['bad depth'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_ihdr(20, 10, 4, 2)));
$cases['bad color type'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_ihdr(20, 10, 8, 5)));
$cases['bad interlace'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_ihdr(20, 10, 8, 2, 2)));
$cases['bad compression'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_chunk('IHDR', pack('NNCCCCC', 20, 10, 8, 2, 1, 0, 0))));
$cases['bad filter method'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_chunk('IHDR', pack('NNCCCCC', 20, 10, 8, 2, 0, 1, 0))));
$cases['short IHDR'] = png_file(20, 10, 8, 2,
  array('ihdr' => png_chunk('IHDR', pack('NNCCCC', 20, 10, 8, 2, 0, 0))));
// Large images, cheap to compress: GD measures them while they fit in
// PHP's memory (decoded in a process of their own, as running out of
// memory is fatal).
foreach (array(array(1000, 1000), array(2400, 2400),
  array(4000, 4000), array(1000001, 1)) as $size) {
  list($w, $h) = $size;
  $z = deflate_init(ZLIB_ENCODING_DEFLATE, array('level' => 9));
  $idat = '';
  $row = "\x00".str_repeat("\x00", $w * 4);
  for ($y = 0; $y < $h; $y++) {
    $idat .= deflate_add($z, $row, ZLIB_NO_FLUSH);
  }
  $idat .= deflate_add($z, '', ZLIB_FINISH);
  $cases["large {$w}x{$h} RGBA"] = png_file($w, $h, 8, 6,
    array('idat' => $idat));
}
// GIF files, for GD's own reader.
function gif_lzw($indexes, $min) {
  $clear = 1 << $min;
  $size = $min + 1;
  $run = max(1, (1 << $size) - $clear - 2);
  $codes = array();
  foreach (array_chunk($indexes, $run) as $chunk) {
    $codes[] = $clear;
    foreach ($chunk as $index) {
      $codes[] = $index;
    }
  }
  $codes[] = $clear + 1;
  $bits = 0;
  $count = 0;
  $out = '';
  foreach ($codes as $code) {
    $bits |= $code << $count;
    $count += $size;
    while ($count >= 8) {
      $out .= chr($bits & 0xff);
      $bits >>= 8;
      $count -= 8;
    }
  }
  if ($count) {
    $out .= chr($bits & 0xff);
  }
  return $out;
}

function gif_blocks($data) {
  $out = '';
  foreach (str_split($data, 255) as $part) {
    $out .= chr(strlen($part)).$part;
  }
  return $out."\x00";
}

function gif_image($w, $h, $options = array()) {
  $min = idx($options, 'min', 2);
  $colors = 1 << $min;
  $lzw = idx($options, 'lzw');
  if ($lzw === null) {
    $indexes = array();
    for ($i = 0; $i < $w * $h; $i++) {
      $indexes[] = ($i * 7) % $colors;
    }
    $lzw = gif_lzw($indexes, $min);
  }
  $table = '';
  for ($i = 0; $i < $colors; $i++) {
    $table .= chr($i * 40 % 256).chr($i * 90 % 256).chr($i * 20 % 256);
  }
  $local = idx($options, 'local', false);
  $flags = idx($options, 'flags', ($local ? 0x80 | ($min - 1) : 0) |
    (idx($options, 'interlace') ? 0x40 : 0));
  return ','.pack('vvvv', idx($options, 'left', 0), idx($options, 'top', 0),
    $w, $h).chr($flags).($local ? $table : '').
    chr(idx($options, 'code_min', $min)).gif_blocks($lzw);
}

function gif_file($sw, $sh, $body, $options = array()) {
  $min = idx($options, 'min', 2);
  $global = idx($options, 'global', true);
  $table = '';
  for ($i = 0; $i < (1 << $min); $i++) {
    $table .= chr($i * 40 % 256).chr($i * 90 % 256).chr($i * 20 % 256);
  }
  return idx($options, 'version', 'GIF89a').pack('vv', $sw, $sh).
    chr($global ? 0xf0 | ($min - 1) : 0x70)."\x00\x00".
    ($global ? $table : '').$body.idx($options, 'trailer', ';');
}

$gce = "!\xf9\x04\x01\x0a\x00\x02\x00";
$loop = "!\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00";
$comment = "!\xfe".gif_blocks('made for the oracle');
foreach (array(array(1, 1), array(10, 7), array(40, 30)) as $size) {
  list($w, $h) = $size;
  $cases["gif {$w}x{$h}"] = gif_file($w, $h, gif_image($w, $h));
  $cases["gif87a {$w}x{$h}"] = gif_file($w, $h, gif_image($w, $h),
    array('version' => 'GIF87a'));
  $cases["gif {$w}x{$h} with a local table"] = gif_file($w, $h,
    gif_image($w, $h, array('local' => true)), array('global' => false));
  $cases["gif {$w}x{$h} 8-bit"] = gif_file($w, $h,
    gif_image($w, $h, array('min' => 8)), array('min' => 8));
  $cases["gif {$w}x{$h} interlaced"] = gif_file($w, $h,
    gif_image($w, $h, array('interlace' => true)));
}
$cases['gif with extensions'] = gif_file(10, 7,
  $loop.$comment.$gce.gif_image(10, 7));
$cases['gif animated'] = gif_file(10, 7,
  $loop.$gce.gif_image(10, 7).$gce.gif_image(4, 3, array('left' => 2)));
$cases['gif second frame broken'] = gif_file(10, 7,
  gif_image(10, 7).',garbage', array('trailer' => ''));
$cases['gif without a trailer'] = gif_file(10, 7, gif_image(10, 7),
  array('trailer' => ''));
$cases['gif truncated in the data'] = substr(gif_file(30, 20,
  gif_image(30, 20)), 0, 40);
$cases['gif first image smaller than the screen'] = gif_file(10, 7,
  gif_image(4, 3));
$cases['gif first image offset'] = gif_file(10, 7,
  gif_image(4, 3, array('left' => 6, 'top' => 4)));
$cases['gif first image outside the screen'] = gif_file(10, 7,
  gif_image(4, 3, array('left' => 8)));
$cases['gif first image larger than the screen'] = gif_file(10, 7,
  gif_image(12, 7));
$cases['gif zero screen'] = gif_file(0, 0, gif_image(0, 0));
$cases['gif without a color table'] = gif_file(10, 7, gif_image(10, 7),
  array('global' => false));
$cases['gif code size 1'] = gif_file(10, 7,
  gif_image(10, 7, array('code_min' => 1)));
$cases['gif code size 9'] = gif_file(10, 7,
  gif_image(10, 7, array('code_min' => 9)));
$cases['gif code size 12'] = gif_file(10, 7,
  gif_image(10, 7, array('code_min' => 12)));
$cases['gif code size 13'] = gif_file(10, 7,
  gif_image(10, 7, array('code_min' => 13)));
$cases['gif first code is the end'] = gif_file(10, 7,
  gif_image(10, 7, array('lzw' => "\x2c")));
$cases['gif clears, then the end'] = gif_file(10, 7,
  gif_image(10, 7, array('lzw' => "\x24\x01")));
$cases['gif no data'] = gif_file(10, 7, gif_image(10, 7, array('lzw' => '')));
$cases['gif one pixel of data'] = gif_file(10, 7,
  gif_image(10, 7, array('lzw' => "\x0c")));
$cases['gif trailer before the image'] = gif_file(10, 7, '');
$cases['gif garbage before the image'] = gif_file(10, 7,
  'zz'.gif_image(10, 7));
$cases['gif extension without a terminator'] = gif_file(10, 7,
  "!\xfe\x03abc".gif_image(10, 7));
$cases['gif version 88a'] = gif_file(10, 7, gif_image(10, 7),
  array('version' => 'GIF88a'));
$cases['gif huge screen'] = gif_file(65535, 65535,
  gif_image(65535, 65535, array('lzw' => "\x0c\x00")));
$cases['gif of 5000 by 4000'] = gif_file(5000, 4000,
  gif_image(5000, 4000, array('lzw' => "\x0c\x00")));
// JPEG files: GD's own, then their segments changed.
function jpeg_gd($w, $h, $options = array()) {
  $img = imagecreatetruecolor($w, $h);
  for ($y = 0; $y < $h; $y++) {
    for ($x = 0; $x < $w; $x++) {
      imagesetpixel($img, $x, $y, (($x * 5) << 16) | (($y * 3) << 8) | 77);
    }
  }
  if (idx($options, 'progressive')) {
    imageinterlace($img, true);
  }
  ob_start();
  imagejpeg($img, null, idx($options, 'quality', 75));
  imagedestroy($img);
  return ob_get_clean();
}

// The segments before the scan (marker byte => body), and the rest.
function jpeg_split($data) {
  $segments = array();
  $at = 2;
  while (true) {
    $marker = ord($data[$at + 1]);
    $length = unpack('n', substr($data, $at + 2, 2))[1];
    $segments[] = array($marker, substr($data, $at + 4, $length - 2));
    $at += 2 + $length;
    if ($marker == 0xda) {
      return array($segments, substr($data, $at));
    }
  }
}

function jpeg_join($segments, $rest) {
  $out = "\xff\xd8";
  foreach ($segments as $segment) {
    list($marker, $body) = $segment;
    $out .= "\xff".chr($marker).pack('n', strlen($body) + 2).$body;
  }
  return $out.$rest;
}

// A changed JPEG file: `$change` gets the segments and the rest by
// reference.
function jpeg_changed($change, $w = 16, $h = 8) {
  list($segments, $rest) = jpeg_split(jpeg_gd($w, $h));
  $change($segments, $rest);
  return jpeg_join($segments, $rest);
}

function jpeg_find($segments, $marker) {
  foreach ($segments as $key => $segment) {
    if ($segment[0] == $marker) {
      return $key;
    }
  }
  return null;
}

foreach (array(array(1, 1), array(17, 9), array(64, 48)) as $size) {
  list($w, $h) = $size;
  $cases["jpeg {$w}x{$h}"] = jpeg_gd($w, $h);
  $cases["jpeg {$w}x{$h} quality 100"] = jpeg_gd($w, $h,
    array('quality' => 100));
  $cases["jpeg {$w}x{$h} progressive"] = jpeg_gd($w, $h,
    array('progressive' => true));
}
$cases['jpeg with exif and a comment'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(
      array(0xe1, "Exif\x00\x00MM\x00*\x00\x00\x00\x08\x00\x00"),
      array(0xfe, 'a comment')));
  });
$cases['jpeg with a restart interval'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xdd, "\x00\x00")));
  });
$cases['jpeg with a bad restart interval'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xdd, "\x00\x00\x00")));
  });
$cases['jpeg truncated in the scan'] = substr(jpeg_gd(64, 48), 0, -100);
$cases['jpeg truncated in the headers'] = substr(jpeg_gd(64, 48), 0, 200);
$cases['jpeg without EOI'] = substr(jpeg_gd(64, 48), 0, -2);
$cases['jpeg with garbage after EOI'] = jpeg_gd(16, 8).'garbage';
$cases['jpeg scan data flipped'] = jpeg_changed(
  function (&$segments, &$rest) {
    for ($i = 10; $i < strlen($rest) - 4; $i += 3) {
      if ($rest[$i] != "\xff" && $rest[$i - 1] != "\xff") {
        $rest[$i] = chr(ord($rest[$i]) ^ 0x5a);
      }
    }
  }, 64, 48);
$cases['jpeg marker inside the scan'] = jpeg_changed(
  function (&$segments, &$rest) {
    $rest = substr($rest, 0, 20)."\xff\xfe\x00\x04ab".substr($rest, 20);
  });
$cases['jpeg second scan'] = jpeg_changed(
  function (&$segments, &$rest) {
    $sos = $segments[jpeg_find($segments, 0xda)][1];
    $rest = substr($rest, 0, -2)."\xff\xda".pack('n', strlen($sos) + 2).
      $sos."\x00\xff\xd9";
  });
$cases['jpeg precision 12'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][0] = chr(12);
  });
$cases['jpeg height 0'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1] = substr_replace($segments[$key][1], "\x00\x00", 1, 2);
  });
$cases['jpeg sampling factor 5'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][7] = chr(0x51);
  });
$cases['jpeg sampling factor 0'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][7] = chr(0x01);
  });
$cases['jpeg too many blocks a unit'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][7] = chr(0x44);
  });
$cases['jpeg duplicate component ids'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][9] = $segments[$key][1][6];
  });
$cases['jpeg undefined quantization table'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][8] = chr(3);
  });
$cases['jpeg quantization table 4'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xdb);
    $segments[$key][1][0] = chr(4);
  });
$cases['jpeg quantization precision 2'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xdb);
    $segments[$key][1][0] = chr(0x20);
  });
$cases['jpeg 16-bit quantization'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xdb);
    $body = $segments[$key][1];
    $out = '';
    while (strlen($body)) {
      $out .= chr(0x10 | (ord($body[0]) & 0x0f));
      foreach (str_split(substr($body, 1, 64)) as $value) {
        $out .= "\x00".$value;
      }
      $body = substr($body, 65);
    }
    $segments[$key][1] = $out;
  });
$cases['jpeg short quantization table'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xdb);
    $segments[$key][1] = substr($segments[$key][1], 0, 40);
  });
$cases['jpeg huffman table class 2'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc4);
    $segments[$key][1][0] = chr(0x20 | (ord($segments[$key][1][0]) & 0x0f));
  });
$cases['jpeg huffman table overflowing'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc4);
    $segments[$key][1][1] = chr(2);
  });
$cases['jpeg huffman table with too many symbols'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xc4,
      "\x13".str_repeat("\x00", 8).str_repeat("\xff", 2).str_repeat("\x00", 6).
      str_repeat("\x01", 510))));
  });
$cases['jpeg DC symbol over 15'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xc4,
      "\x02\x00\x01".str_repeat("\x00", 14)."\x10")));
  });
$cases['jpeg AC symbol over 15'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xc4,
      "\x12\x00\x01".str_repeat("\x00", 14)."\x10")));
  });
$cases['jpeg scan with an undefined huffman table'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xda);
    $segments[$key][1][2] = chr(0x33);
  });
$cases['jpeg scan with an unknown component'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xda);
    $segments[$key][1][1] = chr(9);
  });
$cases['jpeg scan of one component'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xda);
    $body = $segments[$key][1];
    $segments[$key][1] = "\x01".substr($body, 1, 2).substr($body, -3);
  });
$cases['jpeg scan with a progressive selection'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xda);
    $body = $segments[$key][1];
    $segments[$key][1] = substr($body, 0, -3)."\x00\x05\x00";
  });
$cases['jpeg scan before the frame'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $frame = $segments[$key];
    unset($segments[$key]);
    $segments = array_values($segments);
  });
$cases['jpeg two frames'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    array_splice($segments, $key, 0, array($segments[$key]));
  });
$cases['jpeg extended sequential'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][0] = 0xc1;
  });
$cases['jpeg lossless frame'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][0] = 0xc3;
  });
$cases['jpeg arithmetic frame'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][0] = 0xc9;
  });
$cases['jpeg unknown marker'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xf0, 'xx')));
  });
$cases['jpeg DNL marker'] = jpeg_changed(
  function (&$segments, &$rest) {
    array_splice($segments, 1, 0, array(array(0xdc, "\x00\x08")));
  });
$cases['jpeg segment of length 1'] = "\xff\xd8\xff\xfe\x00\x01".
  substr(jpeg_gd(16, 8), 2);
$cases['jpeg fill bytes before a marker'] = "\xff\xd8\xff".
  substr(jpeg_gd(16, 8), 2);
$cases['jpeg grayscale'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1] = substr($segments[$key][1], 0, 5)."\x01".
      substr($segments[$key][1], 6, 3);
    $key = jpeg_find($segments, 0xda);
    $body = $segments[$key][1];
    $segments[$key][1] = "\x01".substr($body, 1, 2).substr($body, -3);
  });
$cases['jpeg four components'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1][5] = chr(4);
    $segments[$key][1] .= "\x04\x11\x01";
    $key = jpeg_find($segments, 0xda);
    $body = $segments[$key][1];
    $segments[$key][1] = "\x04".substr($body, 1, 6)."\x04\x11".
      substr($body, -3);
  });
$cases['jpeg 4000x3000'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1] = substr_replace($segments[$key][1],
      pack('nn', 3000, 4000), 1, 4);
  });
$cases['jpeg of 9000 by 9000'] = jpeg_changed(
  function (&$segments, &$rest) {
    $key = jpeg_find($segments, 0xc0);
    $segments[$key][1] = substr_replace($segments[$key][1],
      pack('nn', 9000, 9000), 1, 4);
  });
$cases['GIF'] = "GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff".
  "!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02".
  "\x02D\x01\x00;";

$out = array();
$measure = '$img = @imagecreatefromstring(file_get_contents("php://stdin"));'.
  'echo json_encode($img === false ? null : array(imagesx($img), imagesy($img)));';
foreach ($cases as $name => $data) {
  // `null` when GD doesn't decode it, `"fatal"` when PHP runs out of
  // memory.
  $process = proc_open(array(PHP_BINARY, '-d', 'memory_limit=128M', '-r',
    $measure), array(0 => array('pipe', 'r'), 1 => array('pipe', 'w')),
    $pipes);
  fwrite($pipes[0], $data);
  fclose($pipes[0]);
  $output = stream_get_contents($pipes[1]);
  fclose($pipes[1]);
  $status = proc_close($process);
  $gd = $status === 0 ? json_decode($output, true) : 'fatal';
  $out[] = array(
    'name' => $name,
    'data' => base64_encode($data),
    'gd' => $gd,
  );
}
echo json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES)."\n";
